//! 開いている文書の状態。画面はこれを読み、変更はすべてここを通す。

use std::collections::BTreeMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gpui::{App, AppContext, Context, Entity, EventEmitter, Task};
use te_core::diagnostics::{self, Diagnostic};
use te_core::document::Edit;
use te_core::engine::{self, Job, Outcome, Recipe, Toolchain};
use te_core::project::{Project, SaveError};
use te_core::rules::{Facts, Profile, Severity};
use te_core::texlog;

use crate::pdf::Pdf;
use crate::settings::{Last, Paths, Settings};

/// 入力が止まってから、索引と検査をやり直すまで。
const QUIET: Duration = Duration::from_millis(250);

pub enum Event {
    /// 別の文書を開いた。
    Opened,
    /// 表示するファイルを変えた、または場所へ移った。
    Jump(Option<Range<usize>>),
    PdfChanged,
}

/// 表示中の PDF と、作ったときの本文。
pub struct Built {
    pub pdf: Pdf,
    revisions: Option<BTreeMap<String, u64>>,
}

pub struct Model {
    paths: Paths,
    pub settings: Settings,
    pub project: Option<Project>,
    pub profile: Profile,
    pub facts: Facts,
    /// ソースに出しているファイル。
    pub current: String,
    pub cursor: usize,
    found: Vec<Diagnostic>,
    compiled: Vec<Diagnostic>,
    pub built: Option<Built>,
    building: Option<Arc<AtomicBool>>,
    pub log: String,
    /// 画面の下に1行で出す知らせ。
    pub notice: Option<String>,
    run: u64,
    recheck: Option<Task<()>>,
}

impl EventEmitter<Event> for Model {}

impl Model {
    pub fn new(paths: Paths, cx: &mut App) -> Entity<Self> {
        let settings = paths.load();
        cx.new(|_| Self {
            paths,
            settings,
            project: None,
            profile: Profile::default(),
            facts: Facts::default(),
            current: String::new(),
            cursor: 0,
            found: Vec::new(),
            compiled: Vec::new(),
            built: None,
            building: None,
            log: String::new(),
            notice: None,
            run: 0,
            recheck: None,
        })
    }

    pub fn change_settings(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut Settings)) {
        change(&mut self.settings);
        self.paths.save(&self.settings);
        cx.notify();
    }

    pub fn say(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        self.notice = Some(message.into());
        cx.notify();
    }

    // ---- 文書 ----

    pub fn open(&mut self, path: &Path, cx: &mut Context<Self>) {
        match Project::open(path) {
            Ok(project) if project.files.is_empty() => {
                self.say("TeX のファイルがありません", cx);
            }
            Ok(project) => {
                self.stop();
                self.current = path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .filter(|name| project.files.contains_key(name))
                    .or_else(|| project.root().map(str::to_owned))
                    .or_else(|| project.files.keys().next().cloned())
                    .unwrap_or_default();
                self.current = first_with_headings(&project, &self.current);
                self.cursor = 0;
                self.compiled.clear();
                self.built = None;
                self.notice = None;
                self.log.clear();
                self.project = Some(project);
                self.check();
                self.load_old_pdf(cx);
                self.remember();
                cx.emit(Event::Opened);
                cx.emit(Event::Jump(None));
                cx.notify();
            }
            Err(error) => {
                log::error!("開けない: {error}");
                self.say("この文書を開けません", cx);
            }
        }
    }

    pub fn reopen(&mut self, last: &Last, cx: &mut Context<Self>) {
        self.open(&last.path, cx);
        let known = self.project.as_ref().is_some_and(|p| p.files.contains_key(&last.file));
        if known {
            self.show(&last.file, Some(last.cursor..last.cursor), cx);
        }
    }

    fn remember(&mut self) {
        let Some(project) = &self.project else { return };
        let path =
            project.root().map_or_else(|| project.folder.clone(), |r| project.folder.join(r));
        self.settings.last = Some(Last { path, file: self.current.clone(), cursor: self.cursor });
        self.paths.save(&self.settings);
    }

    /// 窓を閉じるとき。
    pub fn leave(&mut self, window: Option<(f32, f32, f32, f32)>) {
        self.stop();
        if window.is_some() {
            self.settings.window = window;
        }
        self.remember();
        self.paths.save(&self.settings);
    }

    pub fn show(&mut self, file: &str, span: Option<Range<usize>>, cx: &mut Context<Self>) {
        let Some(document) = self.project.as_ref().and_then(|p| p.document(file)) else { return };
        let length = document.text().len();
        let span = span.filter(|s| s.end <= length && document.text().is_char_boundary(s.start));
        self.current = file.to_owned();
        self.cursor = span.as_ref().map_or(0, |span| span.end);
        cx.emit(Event::Jump(span));
        cx.notify();
    }

    pub fn name(&self) -> String {
        self.project
            .as_ref()
            .and_then(|project| project.folder.file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    // ---- 編集 ----

    pub fn edit(&mut self, edit: Edit, typing: bool, cx: &mut Context<Self>) {
        let current = self.current.clone();
        let Some(document) = self.project.as_mut().and_then(|p| p.document_mut(&current)) else {
            return;
        };
        let line = document.line_of(edit.range.start);
        let before = document.line_count();
        let result =
            if typing { document.type_text(edit) } else { document.apply(vec![edit], "編集") };
        if let Err(error) = result {
            log::error!("編集できない: {error}");
            return;
        }
        let moved = document.line_count() as isize - before as isize;
        self.shift(line, moved);
        self.later(cx);
        cx.notify();
    }

    /// コンパイルで見つけた場所を、行の増減に合わせて動かす。
    fn shift(&mut self, line: usize, moved: isize) {
        for found in &mut self.compiled {
            if found.file.as_ref() == Some(&self.current)
                && let Some(at) = found.line.as_mut().filter(|at| **at > line)
            {
                *at = at.saturating_add_signed(moved);
            }
        }
    }

    pub fn undo(&mut self, redo: bool, cx: &mut Context<Self>) -> Option<usize> {
        let current = self.current.clone();
        let project = self.project.as_mut()?;
        let at = if redo { project.redo(&current) } else { project.undo(&current) }?;
        self.later(cx);
        cx.notify();
        Some(at)
    }

    fn later(&mut self, cx: &mut Context<Self>) {
        self.recheck = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(QUIET).await;
            let _ = this.update(cx, |this, cx| {
                this.check();
                cx.notify();
            });
        }));
    }

    pub fn check(&mut self) {
        let Some(project) = &mut self.project else { return };
        project.refresh();
        self.facts = diagnostics::facts(project, None);
        project.set_syntax(self.profile.syntax(&self.facts));
        self.found = diagnostics::check(project, &self.profile, &self.facts);
    }

    /// 重い順。同じことを静的な検査とコンパイルの両方で見つけたら、1つにする。
    pub fn problems(&self) -> Vec<Diagnostic> {
        let mut all: Vec<Diagnostic> =
            self.found
                .iter()
                .chain(self.compiled.iter().filter(|d| {
                    !self.found.iter().any(|f| f.message == d.message && f.file == d.file)
                }))
                .filter(|found| found.severity != Severity::Info)
                .cloned()
                .collect();
        all.sort_by_key(|found| found.severity as u8);
        all
    }

    // ---- 保存と PDF ----

    /// 変えたファイルをすべて保存する。
    pub fn save(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(project) = &mut self.project else { return false };
        for path in project.modified() {
            if let Err(error) = project.save(&path, false) {
                let message = match error {
                    SaveError::Io(error) => {
                        log::error!("保存できない: {error}");
                        format!("「{path}」を保存できません")
                    }
                    other => format!("{path}：{other}"),
                };
                self.say(message, cx);
                return false;
            }
        }
        self.notice = None;
        self.remember();
        cx.notify();
        true
    }

    pub fn is_building(&self) -> bool {
        self.building.is_some()
    }

    pub fn stop(&mut self) {
        if let Some(cancel) = self.building.take() {
            cancel.store(true, Ordering::Relaxed);
        }
    }

    pub fn build(&mut self, cx: &mut Context<Self>) {
        if self.building.is_some() || !self.save(cx) {
            return;
        }
        let Some(project) = &self.project else { return };
        let Some(root) = project.root().map(str::to_owned) else {
            return self.say("最初に読むファイルを選んでください", cx);
        };
        let text = project.document(&root).map(|d| d.text()).unwrap_or_default();
        let engine = project.settings.engine.clone().or(engine::guess(text).map(str::to_owned));
        let Some(engine) = engine else {
            return self.say("使う TeX を設定で選んでください", cx);
        };
        let recipe = Recipe::new(&engine);
        let job = Job { folder: project.folder.clone(), root, recipe, tools: Toolchain::default() };
        let chosen = self.settings.tex.clone();
        let revisions = revisions(project);
        let cancel = Arc::new(AtomicBool::new(false));
        self.building = Some(cancel.clone());
        self.notice = None;
        self.run += 1;
        let work = cx.background_executor().spawn(async move {
            let job = Job { tools: Toolchain::detect(chosen.as_deref()), ..job };
            let outcome = engine::run(&job, &cancel).map_err(|error| error.to_string())?;
            let pdf = match &outcome.pdf {
                Some(path) => {
                    let bytes = std::fs::read(path).map_err(|error| error.to_string())?;
                    // ほかのアプリで開いていて置けなくても、画面には出す。
                    let placed = engine::publish(&job, path).is_ok();
                    Some((Pdf::load(&bytes).map_err(|error| error.to_string())?, placed))
                }
                None => None,
            };
            Ok::<_, String>((outcome, pdf))
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| this.built(result, revisions, cx));
        })
        .detach();
        cx.notify();
    }

    fn built(
        &mut self,
        result: Result<(Outcome, Option<(Pdf, bool)>), String>,
        revisions: BTreeMap<String, u64>,
        cx: &mut Context<Self>,
    ) {
        self.building = None;
        match result {
            Err(message) => self.say(message, cx),
            Ok((outcome, _)) if outcome.canceled => {}
            Ok((outcome, pdf)) => {
                if let Some(project) = &self.project {
                    let messages = texlog::parse(&outcome.log);
                    self.compiled = diagnostics::from_log(project, &messages, self.run);
                }
                self.log = outcome.log;
                match pdf {
                    Some((pdf, placed)) => {
                        self.built = Some(Built { pdf, revisions: Some(revisions) });
                        if !placed {
                            self.say("PDF のファイルが使用中のため、置き換えられません", cx);
                        }
                    }
                    None => {
                        if !self.settings.keep_pdf {
                            self.built = None;
                        }
                        if !self.compiled.iter().any(|d| d.severity == Severity::Error) {
                            self.say("PDF を作れませんでした", cx);
                        }
                    }
                }
                cx.emit(Event::PdfChanged);
            }
        }
        cx.notify();
    }

    /// 前に作った PDF があれば、開いてすぐに出す。
    fn load_old_pdf(&mut self, cx: &mut Context<Self>) {
        let Some(project) = &self.project else { return };
        let Some(root) = project.root() else { return };
        let path = project.folder.join(root).with_extension("pdf");
        let time = |path: PathBuf| std::fs::metadata(path).and_then(|m| m.modified()).ok();
        let Some(made) = time(path.clone()) else { return };
        let fresh = project
            .reachable()
            .iter()
            .all(|file| time(project.folder.join(file)).is_some_and(|written| written <= made));
        let revisions = fresh.then(|| revisions(project));
        let folder = project.folder.clone();
        let work = cx.background_executor().spawn(async move {
            std::fs::read(path).ok().and_then(|bytes| Pdf::load(&bytes).ok())
        });
        cx.spawn(async move |this, cx| {
            let Some(pdf) = work.await else { return };
            let _ = this.update(cx, |this, cx| {
                let same = this.project.as_ref().is_some_and(|p| p.folder == folder);
                if same && this.built.is_none() {
                    this.built = Some(Built { pdf, revisions });
                    cx.emit(Event::PdfChanged);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// 出している PDF が、いまの本文から作ったものではない。
    pub fn is_stale(&self) -> bool {
        match (&self.built, &self.project) {
            (Some(built), Some(project)) => built.revisions.as_ref() != Some(&revisions(project)),
            _ => false,
        }
    }
}

fn revisions(project: &Project) -> BTreeMap<String, u64> {
    project
        .reachable()
        .into_iter()
        .filter_map(|path| {
            let revision = project.document(&path)?.revision();
            Some((path, revision))
        })
        .collect()
}

/// 本文を別のファイルに分けた文書では、見出しのある最初のファイルを出す。
fn first_with_headings(project: &Project, chosen: &str) -> String {
    let has = |path: &str| project.index(path).is_some_and(|index| !index.headings.is_empty());
    if Some(chosen) != project.root() || has(chosen) {
        return chosen.to_owned();
    }
    project.reachable().into_iter().find(|path| has(path)).unwrap_or_else(|| chosen.to_owned())
}
