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
use te_core::fixes::Context as Rules;
use te_core::project::{Project, SaveError};
use te_core::rules::{Facts, Profile, Punctuation, Severity};
use te_core::synctex::{self, Sync};
use te_core::template::{Library, Package};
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
    /// PDF のこの場所を見せる。
    Reveal(synctex::Place),
}

/// 表示中の PDF と、作ったときの本文。
pub struct Built {
    pub pdf: Pdf,
    pub sync: Option<Arc<Sync>>,
    revisions: Option<BTreeMap<String, u64>>,
}

pub struct Model {
    paths: Paths,
    pub settings: Settings,
    pub project: Option<Project>,
    pub library: Library,
    /// 文書に使っているテンプレート。
    pub package: Option<Package>,
    /// テンプレートの原本の本文。変更禁止の部分と比べる。
    originals: BTreeMap<String, String>,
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
    /// 知らせの横に、取り消す操作を出す。
    pub can_revert: bool,
    /// 直す前のページ数と問題の数。
    before: Option<(usize, usize)>,
    run: u64,
    /// 本文が変わり、まだ調べ直していない。見つけた場所はずれているおそれがある。
    unchecked: bool,
    recheck: Option<Task<()>>,
}

impl EventEmitter<Event> for Model {}

impl Model {
    pub fn new(paths: Paths, cx: &mut App) -> Entity<Self> {
        let settings = paths.load();
        let library = Library::new(template_folders(&paths));
        cx.new(|_| Self {
            paths,
            settings,
            project: None,
            library,
            package: None,
            originals: BTreeMap::new(),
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
            can_revert: false,
            before: None,
            run: 0,
            unchecked: false,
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
        self.can_revert = false;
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
                self.forget_change();
                self.log.clear();
                self.project = Some(project);
                self.load_template();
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

    // ---- テンプレート ----

    fn load_template(&mut self) {
        let key = self.project.as_ref().and_then(|p| p.settings.template.clone());
        self.package = key.as_deref().and_then(|key| self.library.find(key));
        self.profile = match &self.package {
            Some(package) => self.library.profile(package),
            None => Profile::default(),
        };
        self.originals.clear();
        if key.is_some() && self.package.is_none() {
            self.notice = Some("この文書のテンプレートがありません".into());
        }
        let (Some(project), Some(package)) = (&self.project, &self.package) else { return };
        for (path, file) in &project.files {
            let bytes = std::fs::read(package.original().join(path));
            if let Some(text) = bytes.ok().and_then(|b| file.document.encoding().decode(&b)) {
                self.originals.insert(path.clone(), text);
            }
        }
    }

    /// 開いている文書に使うテンプレートを変える。
    pub fn use_template(&mut self, key: Option<String>, cx: &mut Context<Self>) {
        self.change_project(cx, |settings| settings.template = key);
        self.load_template();
        self.check();
        cx.notify();
    }

    pub fn change_project(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut te_core::project::Settings),
    ) {
        let Some(project) = &mut self.project else { return };
        change(&mut project.settings);
        if let Err(error) = project.save_settings() {
            log::error!("文書の設定を保存できない: {error}");
            self.say("文書の設定を保存できません", cx);
        }
        self.check();
        cx.notify();
    }

    pub fn with_rules<T>(&self, run: impl FnOnce(&Rules<'_>) -> T) -> Option<T> {
        let original = |path: &str| self.originals.get(path).cloned();
        Some(run(&Rules {
            project: self.project.as_ref()?,
            profile: &self.profile,
            facts: &self.facts,
            original: &original,
        }))
    }

    /// 使うエンジン。文書の設定、テンプレート、ソースからの推定の順。
    pub fn engine(&self) -> Option<String> {
        let project = self.project.as_ref()?;
        let guess = || {
            let text = project.document(project.root()?)?.text();
            engine::guess(text).map(str::to_owned)
        };
        let package = self.package.as_ref().and_then(|p| p.manifest.engines.first().cloned());
        project.settings.engine.clone().or(package).or_else(guess)
    }

    /// 外部プログラムの許可を結び付ける名前。
    pub fn permission_key(&self) -> String {
        self.package.as_ref().map_or_else(|| "document".to_owned(), Package::key)
    }

    pub fn allows_programs(&self) -> bool {
        let allowed = self.project.as_ref().and_then(|p| p.settings.shell_escape_for.clone());
        allowed.as_deref() == Some(&self.permission_key())
    }

    /// 外部プログラムの実行が要る文書か。
    pub fn needs_programs(&self) -> bool {
        self.facts.packages.iter().any(|name| name == "minted")
            || self.package.as_ref().is_some_and(|p| !p.manifest.shell_escape.is_empty())
    }

    // ---- 確認した変更 ----

    /// 確認の済んだ変更を加え、その場所を見せる。`inserts` なら、入れたものの後ろへカーソルを移す。
    pub fn apply_at(
        &mut self,
        edits: BTreeMap<String, Vec<Edit>>,
        label: &str,
        inserts: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let first = |edits: &Vec<Edit>| edits.iter().map(|edit| edit.range.start).min();
        let place = match edits.get(&self.current).and_then(first) {
            Some(at) => Some((self.current.clone(), at)),
            None => edits.iter().find_map(|(path, edits)| Some((path.clone(), first(edits)?))),
        };
        let (current, cursor) = (self.current.clone(), self.cursor);
        let document = self.project.as_mut().and_then(|p| p.document_mut(&current));
        let pin = document.map(|document| document.pin(cursor..cursor));
        let done = self.apply(edits, label, cx);
        let document = self.project.as_mut().and_then(|p| p.document_mut(&current));
        let moved = document.zip(pin).and_then(|(document, pin)| {
            let moved = document.pinned(pin);
            document.unpin(pin);
            moved
        });
        if done && inserts {
            self.show(&current, moved, cx);
        } else if done && let Some((path, at)) = place {
            self.show(&path, Some(at..at), cx);
        }
        done
    }

    /// 本文が変わってから、まだ調べ直していないか。
    pub fn is_unchecked(&self) -> bool {
        self.unchecked
    }

    /// 確認の済んだ変更を加え、前の内容を記録する。
    pub fn apply(
        &mut self,
        edits: BTreeMap<String, Vec<Edit>>,
        label: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let count = self.problems().len();
        let Some(project) = &mut self.project else { return false };
        let before: Vec<(String, Vec<u8>)> = edits
            .keys()
            .filter_map(|path| Some((path.clone(), project.document(path)?.to_bytes().ok()?)))
            .collect();
        let mut moves = Vec::new();
        for (path, edits) in &edits {
            let Some(document) = project.document(path) else { continue };
            for edit in edits {
                let (first, last) =
                    (document.line_of(edit.range.start), document.line_of(edit.range.end));
                let moved = edit.text.matches('\n').count() as isize - (last - first) as isize;
                moves.push((path.clone(), first, moved));
            }
        }
        // 後ろから動かせば、前の行の番号は変わらない。
        moves.sort_by_key(|(_, line, _)| std::cmp::Reverse(*line));
        if let Err(error) = project.apply(edits, label) {
            log::error!("変更できない: {error}");
            self.say("ソースが変わったため、変更しませんでした", cx);
            return false;
        }
        if let Err(error) = project.record(label, now(), &before) {
            log::error!("変更を記録できない: {error}");
        }
        for (path, line, moved) in moves {
            self.shift(&path, line, moved);
        }
        self.before = self.built.as_ref().map(|built| (built.pdf.pages.len(), count));
        self.notice = None;
        self.check();
        self.rescue(count);
        cx.notify();
        true
    }

    /// 直したことで問題が増えていたら、知らせて取り消せるようにする。
    fn rescue(&mut self, before: usize) {
        let after = self.problems().len();
        if after > before {
            self.notice = Some(format!("この変更で、問題が {} 件増えました", after - before));
            self.can_revert = true;
        }
    }

    pub fn revert(&mut self, cx: &mut Context<Self>) {
        self.notice = None;
        self.can_revert = false;
        if let Some(at) = self.undo(false, cx) {
            let current = self.current.clone();
            self.check();
            self.show(&current, Some(at..at), cx);
        }
    }

    /// 直した後の PDF を、前と比べる。
    fn compare(&mut self, pages: usize, cx: &mut Context<Self>) {
        let Some((old_pages, old_count)) = self.before.take() else { return };
        let count = self.problems().len();
        if old_pages != pages {
            self.say(format!("PDF が {old_pages} ページから {pages} ページになりました"), cx);
            self.can_revert = true;
        } else if count > old_count {
            self.rescue(old_count);
        }
    }

    // ---- ソースと PDF の行き来 ----

    /// カーソルの行を、PDF で見せる。
    pub fn find_in_pdf(&mut self, cx: &mut Context<Self>) {
        let place = (|| {
            let project = self.project.as_ref()?;
            let document = project.document(&self.current)?;
            let line = document.line_of(self.cursor.min(document.text().len()));
            let path = project.folder.join(&self.current);
            self.built.as_ref()?.sync.as_ref()?.forward(&path.to_string_lossy(), line)
        })();
        match place {
            Some(place) => cx.emit(Event::Reveal(place)),
            None => self.say("この行は PDF にありません", cx),
        }
    }

    /// PDF の場所（ページと、1/72 インチ単位の位置）に当たるソースへ移る。
    pub fn find_in_source(&mut self, page: usize, x: f64, y: f64, cx: &mut Context<Self>) {
        let found = (|| {
            let project = self.project.as_ref()?;
            let sync = self.built.as_ref()?.sync.clone()?;
            let (path, line) = sync.inverse(page, x, y)?;
            let file = project
                .files
                .keys()
                .find(|file| synctex::key(&project.folder.join(file)) == path)?
                .clone();
            let document = project.document(&file)?;
            let at = document.line_range(line.min(document.line_count() - 1)).start;
            Some((file, at))
        })();
        match found {
            Some((file, at)) => self.show(&file, Some(at..at), cx),
            None => self.say("この場所に当たるソースが見つかりません", cx),
        }
    }

    /// 文字コードを決めて読み直す。
    pub fn decide_encoding(
        &mut self,
        file: &str,
        encoding: te_core::encoding::Encoding,
        cx: &mut Context<Self>,
    ) {
        // この後で読み直すので、ほかのファイルの編集を先に保存する。
        if !self.save(cx) {
            return;
        }
        let Some(project) = &mut self.project else { return };
        if let Err(error) = project.load(file, Some(encoding)) {
            log::error!("読み直せない: {error}");
        }
        project.undecided.retain(|(path, _)| path != file);
        project.settings.encodings.insert(file.to_owned(), encoding.name().to_owned());
        let path =
            project.root().map_or_else(|| project.folder.join(file), |r| project.folder.join(r));
        if project.save_settings().is_ok() && project.undecided.is_empty() {
            self.open(&path, cx);
        }
        cx.notify();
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

    /// 入力された文字。設定していれば、句読点を文書の形に直す。
    pub fn typed(&self, at: usize, text: &str) -> String {
        let style = self.punctuation();
        let (true, Some(style), Some(project)) =
            (self.settings.convert_typed, style, &self.project)
        else {
            return text.to_owned();
        };
        // 数式・コード・コメントの中では変えない。
        let plain = project.document(&self.current).is_some_and(|document| {
            let line = document.line_of(at.min(document.text().len()));
            let start = document.line_range(line).start;
            let before = &document.text()[start..at.min(document.text().len())];
            !before.replace("\\%", "").contains('%') && before.matches('$').count() % 2 == 0
        });
        let coded = project.index(&self.current).is_some_and(|index| {
            index.ancestor(index.environment_at(at), te_core::index::is_code).is_some()
        });
        if plain && !coded {
            te_core::punctuation::convert_typed(text, style)
        } else {
            text.to_owned()
        }
    }

    /// 文書の句読点の形。テンプレートの決まりを、文書の設定より優先する。
    pub fn punctuation(&self) -> Option<Punctuation> {
        let ruled = self.profile.punctuation(&self.facts).and_then(|(style, _)| style);
        let chosen = self.project.as_ref().and_then(|p| p.settings.punctuation.clone());
        ruled.or_else(|| Punctuation::parse(&chosen?))
    }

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
        self.notice = None;
        self.before = None;
        self.can_revert = false;
        let moved = document.line_count() as isize - before as isize;
        self.shift(&current, line, moved);
        self.later(cx);
        cx.notify();
    }

    /// 直前の変更だけを取り消せる状態を終える。ほかの編集の後に、別のものを取り消さないため。
    fn forget_change(&mut self) {
        self.before = None;
        self.can_revert = false;
    }

    /// コンパイルで見つけた場所を、行の増減に合わせて動かす。
    fn shift(&mut self, file: &str, line: usize, moved: isize) {
        for found in &mut self.compiled {
            if found.file.as_deref() == Some(file)
                && let Some(at) = found.line.as_mut().filter(|at| **at > line)
            {
                *at = at.saturating_add_signed(moved);
            }
        }
    }

    pub fn undo(&mut self, redo: bool, cx: &mut Context<Self>) -> Option<usize> {
        let current = self.current.clone();
        let project = self.project.as_mut()?;
        let count = |project: &Project| {
            let lines = |(path, file): (&String, &te_core::project::File)| {
                (path.clone(), file.document.line_count() as isize)
            };
            project.files.iter().map(lines).collect::<Vec<_>>()
        };
        let before = count(project);
        let at = if redo { project.redo(&current) } else { project.undo(&current) }?;
        let line = project.document(&current).map_or(0, |document| document.line_of(at));
        let after = count(project);
        self.forget_change();
        for ((path, old), (_, new)) in before.into_iter().zip(after) {
            // ほかのファイルは戻した場所がわからないので、先頭からずれたとみなす。
            let line = if path == current { line } else { 0 };
            self.shift(&path, line, new - old);
        }
        self.later(cx);
        cx.notify();
        Some(at)
    }

    fn later(&mut self, cx: &mut Context<Self>) {
        self.unchecked = true;
        self.recheck = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(QUIET).await;
            let _ = this.update(cx, |this, cx| {
                this.check();
                cx.notify();
            });
        }));
    }

    pub fn check(&mut self) {
        self.unchecked = false;
        let Some(project) = &mut self.project else { return };
        project.refresh();
        let engine = project.settings.engine.clone();
        let first = self.package.as_ref().and_then(|p| p.manifest.engines.first().cloned());
        self.facts = diagnostics::facts(project, engine.or(first).as_deref());
        project.set_syntax(self.profile.syntax(&self.facts));
        self.found = diagnostics::check(project, &self.profile, &self.facts);
        let kept = self.with_rules(|rules| rules.check_protected()).unwrap_or_default();
        self.found.extend(kept);
    }

    /// 重い順。同じことを静的な検査とコンパイルの両方で見つけたら、1つにする。
    pub fn problems(&self) -> Vec<Diagnostic> {
        // いまの本文で作った PDF があれば、幅の推定より実際の結果を信じる。
        let measured = self.built.is_some() && !self.is_stale() && self.run > 0;
        let mut all: Vec<Diagnostic> =
            self.found
                .iter()
                .filter(|found| {
                    found.rule != "overfull-table" || !(measured || self.is_measured(found))
                })
                .chain(self.compiled.iter().filter(|d| {
                    !self.found.iter().any(|f| f.message == d.message && f.file == d.file)
                }))
                .filter(|found| found.severity != Severity::Info)
                .cloned()
                .collect();
        all.sort_by_key(|found| found.severity as u8);
        all
    }

    /// 前の PDF を作ったとき、その表が実際にはみ出していたか。
    fn is_measured(&self, found: &Diagnostic) -> bool {
        let document =
            self.project.as_ref().zip(found.file.as_ref()).and_then(|(p, f)| p.document(f));
        let Some((document, span)) = document.zip(found.span.as_ref()) else { return false };
        let length = document.text().len();
        // 図表の題の行まで、少し広く見る。
        let first = document.line_of(span.start.min(length)).saturating_sub(4);
        let lines = first..=document.line_of(span.end.min(length)) + 2;
        self.compiled.iter().any(|other| {
            other.rule == found.rule
                && other.file == found.file
                && other.line.is_some_and(|line| lines.contains(&line))
        })
    }

    /// 問題の直し方。本文が変わって場所がずれた問題には、出さない。
    pub fn fixes(&self, problem: &Diagnostic) -> Vec<te_core::fixes::Fix> {
        let same = |other: &&Diagnostic| {
            (&other.rule, &other.message, &other.file, &other.span)
                == (&problem.rule, &problem.message, &problem.file, &problem.span)
        };
        let now = self.found.iter().chain(&self.compiled).find(same);
        let Some(now) = now.filter(|_| !self.unchecked) else { return Vec::new() };
        self.with_rules(|rules| rules.fixes(now)).unwrap_or_default()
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
        let engine = self.engine();
        let Some(engine) = engine else {
            return self.say("使う TeX を設定で選んでください", cx);
        };
        let mut recipe = self
            .package
            .as_ref()
            .and_then(|package| package.recipe(Some(&engine)))
            .unwrap_or_else(|| Recipe::new(&engine));
        recipe.shell_escape = self.allows_programs();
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
                    let sync = outcome.synctex.as_deref().and_then(|path| Sync::load(path).ok());
                    let pdf = Pdf::load(&bytes).map_err(|error| error.to_string())?;
                    Some((pdf, sync.map(Arc::new), placed))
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
        result: Result<(Outcome, Option<Made>), String>,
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
                    Some((pdf, sync, placed)) => {
                        let pages = pdf.pages.len();
                        self.built = Some(Built { pdf, sync, revisions: Some(revisions) });
                        self.compare(pages, cx);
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
        let sync = root.rsplit('/').next().unwrap_or(root).rsplit_once('.').map(|(stem, _)| {
            project.folder.join(te_core::project::DATA).join(format!("build/{stem}.synctex.gz"))
        });
        let work = cx.background_executor().spawn(async move {
            let pdf = std::fs::read(path).ok().and_then(|bytes| Pdf::load(&bytes).ok())?;
            Some((pdf, sync.and_then(|path| Sync::load(&path).ok()).map(Arc::new)))
        });
        cx.spawn(async move |this, cx| {
            let Some((pdf, sync)) = work.await else { return };
            let _ = this.update(cx, |this, cx| {
                let same = this.project.as_ref().is_some_and(|p| p.folder == folder);
                if same && this.built.is_none() {
                    this.built = Some(Built { pdf, sync, revisions });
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

type Made = (Pdf, Option<Arc<Sync>>, bool);

/// 利用者の置き場所を先に、同梱のものを後に見る。
fn template_folders(paths: &Paths) -> Vec<PathBuf> {
    let mut folders = vec![paths.templates.clone()];
    if let Some(folder) =
        std::env::current_exe().ok().and_then(|exe| Some(exe.parent()?.to_owned()))
    {
        folders.push(folder.join("templates"));
    }
    // 開発中は、ソースの中のものを使う。
    #[cfg(debug_assertions)]
    folders.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../templates"));
    folders
}

pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |time| time.as_secs())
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
