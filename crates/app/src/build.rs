//! PDF を作る。入力に合わせて組む経路と、出力のために組む経路を分ける。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

use gpui::{AppContext, Context, Task};
use te_core::compare::{self, Base, Counts};
use te_core::diagnostics::{self, Diagnostic, Origin};
use te_core::engine::{self, Job, Outcome, Recipe, Toolchain};
use te_core::live::{self, CopyError};
use te_core::output::{self, Made};
use te_core::project::{DATA, Outside, Stamps};
use te_core::rules::Severity;
use te_core::synctex::Sync;
use te_core::texlog;

use crate::model::{Built, Event, Model, revisions};
use crate::pdf::Pdf;
use crate::progress::{Place, Stages, Working};

/// 入力が止まってから組むまで。
const QUIET: Duration = Duration::from_millis(800);
/// 入力が続いていても、ここまでには組み始める。
const LONGEST: Duration = Duration::from_secs(3);
/// 外での変更を見る間隔。
const WATCH: Duration = Duration::from_secs(2);
/// 参照が落ち着くまで、続けて組み直す回数。
const SETTLE: u8 = 3;

const EMPTY: &str = "本文がまだありません";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Goal {
    /// 写しで組み、画面に出す。
    Live,
    /// 元の場所で組み、画面に出す。
    Here,
    Output,
}

pub(crate) struct Running {
    id: u64,
    goal: Goal,
    /// 利用者が求めたもの。
    forced: bool,
    cancel: Arc<AtomicBool>,
    started: Instant,
    stages: Stages,
}

/// 前に組んだときの、段階ごとの時間。表示用と出力用を分ける。
#[derive(Default)]
pub(crate) struct Past([Vec<Duration>; 2]);

impl Past {
    /// まだ組んだことがないときの見積もり。
    fn expect(&self, goal: Goal) -> Vec<Duration> {
        let output = goal != Goal::Live;
        let known = &self.0[usize::from(output)];
        if !known.is_empty() {
            return known.clone();
        }
        let guess: &[u64] = if output { &[3000, 2500, 300] } else { &[3000, 300] };
        guess.iter().map(|time| Duration::from_millis(*time)).collect()
    }
}

/// 入力に合わせた更新の状態。
#[derive(Default)]
pub(crate) struct Live {
    /// 組み始めるのを待っている。
    wait: Option<Task<()>>,
    since: Option<Instant>,
    /// 組んでいる間に、もう一度組む必要が出た。`true` なら、利用者が求めたもの。
    again: Option<bool>,
    /// 参照を落ち着かせるために、続けて組んだ回数。
    settled: u8,
    /// 自動で更新できない理由。
    pub(crate) blocked: Option<String>,
    too_large: bool,
    watch: Option<Task<()>>,
    /// 本文の、外での変更を見ている。
    pub(crate) look: Option<Task<()>>,
    pub(crate) seen: Stamps,
    /// もう知らせた、外での変更。
    pub(crate) told: Vec<Outside>,
}

/// 出力の進みぐあい。
#[derive(Default)]
pub enum Export {
    #[default]
    Idle,
    Running,
    /// 組み終わり、置く前に確かめてもらっている。
    Ready {
        made: Made,
        found: Vec<Diagnostic>,
    },
}

enum Failure {
    TooLarge,
    Other(String),
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self::Other(message)
    }
}

struct Finished {
    outcome: Outcome,
    pdf: Option<(Pdf, Option<Arc<Sync>>)>,
    made: Option<Made>,
    /// 組んだフォルダ。SyncTeX の場所はここを指す。
    folder: PathBuf,
}

/// 組んで、できたものを読む。画面とは別のスレッドで動かす。
fn work(
    job: Job,
    tex: Option<PathBuf>,
    texts: Option<BTreeMap<String, Vec<u8>>>,
    output: Option<bool>,
    cancel: &Arc<AtomicBool>,
    stages: &Stages,
) -> Result<Finished, Failure> {
    let text = |error: &dyn std::fmt::Display| Failure::Other(error.to_string());
    let folder = match &texts {
        Some(texts) => live::copy(&job.folder, &job.root, texts).map_err(|error| match error {
            CopyError::TooLarge => Failure::TooLarge,
            CopyError::Io(error) => {
                log::error!("写しを作れない: {error}");
                Failure::Other("更新のための写しを作れません".into())
            }
        })?,
        None => job.folder.clone(),
    };
    let job = Job { folder: folder.clone(), tools: Toolchain::detect(tex.as_deref()), ..job };
    let place = job.root.rsplit_once('/').map_or(folder.clone(), |(part, _)| folder.join(part));
    if output.is_some() {
        output::clear(&place).map_err(|_| Failure::Other("作業用のフォルダを使えません".into()))?;
    }
    let finish = || {
        let outcome = engine::run_with(&job, cancel, &|program| {
            stages.begin(match program {
                "dvipdfmx" => "PDF にしています",
                name if Some(name) == job.recipe.bibliography.as_deref() => "文献をまとめています",
                _ => "ページを組んでいます",
            });
        });
        let outcome = outcome.map_err(|error| text(&error))?;
        stages.begin("仕上げています");
        let mut made = None;
        let mut pdf = None;
        if let Some(path) = &outcome.pdf {
            let bytes = Made::read(path).map_err(|error| text(&error))?;
            let sync = outcome.synctex.as_deref().and_then(|path| Sync::load(path).ok());
            let shown = Pdf::load(bytes.pdf()).map_err(|error| text(&error))?;
            pdf = Some((shown, sync.map(Arc::new)));
            made = output.is_some().then_some(bytes);
        }
        Ok(Finished { outcome, pdf, made, folder })
    };
    let result = finish();
    if output == Some(true)
        && let Err(error) = output::clear(&place)
    {
        log::error!("途中のファイルを消せない: {error}");
    }
    result
}

impl Live {
    pub(crate) fn is_too_large(&self) -> bool {
        self.too_large
    }
}

impl Model {
    // ---- 入力に合わせた更新 ----

    /// 本文や設定が変わった。手が止まったら組む。
    pub(crate) fn changed(&mut self, cx: &mut Context<Self>) {
        self.live.settled = 0;
        if !self.settings.live || self.project.is_none() || self.live.blocked.is_some() {
            return;
        }
        if self.building.is_some() {
            self.live.again.get_or_insert(false);
            return;
        }
        let since = *self.live.since.get_or_insert_with(Instant::now);
        self.wait(QUIET.min(LONGEST.saturating_sub(since.elapsed())), false, cx);
    }

    fn wait(&mut self, time: Duration, forced: bool, cx: &mut Context<Self>) {
        self.live.wait = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(time).await;
            let _ = this.update(cx, |this, cx| this.start(forced, cx));
        }));
    }

    /// 自動で更新できない理由を、1度だけ伝える。
    fn block(&mut self, reason: impl Into<String>, cx: &mut Context<Self>) {
        let reason = reason.into();
        if self.live.blocked.as_ref() != Some(&reason) {
            self.say(reason.clone(), cx);
            self.live.blocked = Some(reason);
        }
    }

    /// 文書やエンジンを替えたので、できなかった理由を忘れる。
    pub(crate) fn unblock(&mut self) {
        let old = std::mem::take(&mut self.live);
        let Live { watch, look, seen, told, .. } = old;
        self.live = Live { watch, look, seen, told, ..Live::default() };
    }

    pub fn set_live(&mut self, on: bool, cx: &mut Context<Self>) {
        self.change_settings(cx, |settings| settings.live = on);
        self.unblock();
        if on && self.is_stale() | self.built.is_none() {
            self.changed(cx);
        }
    }

    /// いますぐ更新する。
    pub fn build(&mut self, cx: &mut Context<Self>) {
        if self.building.is_some() {
            self.live.again = Some(true);
            return;
        }
        self.live.blocked = None;
        self.start(true, cx);
    }

    /// 組み方。まだプログラムの場所は入れない。
    pub(crate) fn job(&self) -> Result<Job, String> {
        let project = self.project.as_ref().ok_or("文書がありません")?;
        let root = project.root().ok_or("最初に読むファイルを選んでください")?.to_owned();
        let engine = self.engine().ok_or("使う TeX を設定で選んでください")?;
        let package = self.package.as_ref();
        let mut recipe = package
            .and_then(|package| package.recipe(Some(&engine)))
            .unwrap_or_else(|| Recipe::new(&engine));
        recipe.shell_escape = self.allows_programs();
        let (folder, tools) = (project.folder.clone(), Toolchain::default());
        Ok(Job { folder, root, recipe, tools, quick: false })
    }

    fn start(&mut self, forced: bool, cx: &mut Context<Self>) {
        self.live.wait = None;
        self.live.since = None;
        if self.building.is_some() {
            return;
        }
        if self.typesetting.comes_first() {
            // 数式を先に組む。
            self.live.again = Some(forced || self.live.again == Some(true));
            return;
        }
        if self.is_unchecked() {
            self.check();
        }
        let mut job = match self.job() {
            Ok(job) => job,
            Err(message) if forced => return self.say(message, cx),
            Err(_) => return,
        };
        let Some(project) = &self.project else { return };
        let outside = project.reads_outside()
            || job.recipe.environment.values().any(|value| value.contains(".."));
        let mut texts = None;
        if outside || self.live.too_large {
            if !forced {
                let why =
                    if outside { "外のファイルを読む文書" } else { "大きい文書" };
                return self.block(format!("{why}は、F5 を押したときに更新します"), cx);
            }
            if !self.save(cx) {
                return;
            }
        } else {
            // 閉じていない間は、前の PDF を残す。
            if !forced && self.is_open() {
                return cx.notify();
            }
            let bytes = project.files.iter().map(|(path, file)| {
                let bytes = file.document.to_bytes().map_err(|c| (path.clone(), c))?;
                Ok((path.clone(), bytes))
            });
            match bytes.collect::<Result<_, (String, char)>>() {
                Ok(all) => texts = Some(all),
                Err((path, c)) => {
                    let message =
                        format!("{path}：「{c}」は、このファイルの文字コードで使えません");
                    return self.say(message, cx);
                }
            }
            job.quick = true;
        }
        let goal = if texts.is_some() { Goal::Live } else { Goal::Here };
        self.launch(job, goal, texts, None, forced, cx);
    }

    /// 括弧・環境・数式が閉じていない。
    fn is_open(&self) -> bool {
        let Some(project) = &self.project else { return false };
        project
            .reachable()
            .iter()
            .filter_map(|path| project.index(path))
            .any(|index| !index.problems.is_empty())
    }

    fn launch(
        &mut self,
        job: Job,
        goal: Goal,
        texts: Option<BTreeMap<String, Vec<u8>>>,
        output: Option<bool>,
        forced: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(project) = &self.project else { return };
        let revisions = revisions(project);
        self.run += 1;
        let (id, tex) = (self.run, self.settings.tex.clone());
        let cancel = Arc::new(AtomicBool::new(false));
        let stages = Stages::default();
        self.building = Some(Running {
            id,
            goal,
            forced,
            cancel: cancel.clone(),
            started: Instant::now(),
            stages: stages.clone(),
        });
        let work =
            cx.background_spawn(async move { work(job, tex, texts, output, &cancel, &stages) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| this.finished(id, goal, result, revisions, cx));
        })
        .detach();
        cx.notify();
    }

    fn finished(
        &mut self,
        id: u64,
        goal: Goal,
        result: Result<Finished, Failure>,
        revisions: BTreeMap<String, u64>,
        cx: &mut Context<Self>,
    ) {
        // 止めた後に、別のものが始まっている。
        let Some(running) = self.building.take_if(|running| running.id == id) else { return };
        cx.notify();
        let mut unsettled = false;
        match result {
            Err(Failure::TooLarge) => {
                self.live.too_large = true;
                self.live.again = None;
                if running.forced {
                    return self.start(true, cx);
                }
                self.block("大きい文書は、F5 を押したときに更新します", cx);
            }
            Err(Failure::Other(message)) if goal == Goal::Output => {
                self.export = Export::Idle;
                cx.emit(Event::Exported(Err(message)));
            }
            Err(Failure::Other(message)) => self.block(message, cx),
            Ok(finished) if finished.outcome.canceled => {
                if goal == Goal::Output {
                    self.export = Export::Idle;
                    cx.emit(Event::Exported(Err("時間がかかりすぎるため、中止しました".into())));
                }
            }
            Ok(finished) => {
                if finished.pdf.is_some() {
                    self.past.0[usize::from(goal != Goal::Live)] =
                        running.stages.times(Instant::now());
                }
                unsettled = self.take(finished, goal, running.forced, revisions, cx);
            }
        }
        if let Some(forced) = self.live.again.take() {
            self.start(forced || !self.settings.live, cx);
        } else if unsettled && self.live.settled < SETTLE {
            self.live.settled += 1;
            self.wait(QUIET, true, cx);
        } else if self.compiled.iter().any(|found| found.rule == te_core::chart::RULE) {
            // 直し方を正しく出すために、本文の高さを測っておく。
            self.measure(cx);
        }
    }

    /// 組んだ結果を画面に出す。もう一度組む必要があれば `true`。
    fn take(
        &mut self,
        finished: Finished,
        goal: Goal,
        forced: bool,
        revisions: BTreeMap<String, u64>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Finished { outcome, pdf, made, folder } = finished;
        let unsettled = outcome.unsettled && goal == Goal::Live && outcome.success();
        if let Some(project) = &self.project {
            let messages = texlog::parse(&outcome.log);
            self.compiled = diagnostics::from_log(project, &messages, self.run, self.area());
            if unsettled {
                // 組み直せば消えるものを、いったん出さない。
                self.compiled.retain(|found| !is_reference(found));
            }
        }
        self.log = outcome.log;
        let done = pdf.is_some();
        let failed = self.compiled.iter().any(|d| d.severity == Severity::Error);
        // 書き始めたばかりで、出すページがない。
        let empty = !done && !failed && texlog::is_empty(&self.log);
        if let Some((pdf, sync)) = pdf {
            let pages = pdf.pages.len();
            self.built =
                Some(Built { pdf, sync, folder, revisions: Some(revisions), run: self.run });
            cx.emit(Event::PdfChanged);
            if goal != Goal::Output {
                self.compare(pages, cx);
            }
        }
        if goal == Goal::Output {
            match made {
                Some(made) => self.review(made, cx),
                None => {
                    self.export = Export::Idle;
                    let first = self.compiled.iter().find(|d| d.severity == Severity::Error);
                    let why = match first {
                        _ if empty => EMPTY.to_owned(),
                        Some(d) => format!("PDF を作れませんでした。{}", d.message),
                        None => "PDF を作れませんでした".to_owned(),
                    };
                    cx.emit(Event::Exported(Err(why)));
                }
            }
        } else if empty {
            if forced {
                self.say(EMPTY, cx);
            }
        } else if !done && !failed {
            self.say("PDF を作れませんでした", cx);
        }
        unsettled
    }

    /// 数式を組むために、自動の更新を止める。利用者が求めたものなら、止めずに偽を返す。
    pub(crate) fn give_way(&mut self) -> bool {
        match &self.building {
            None => true,
            Some(running) if running.goal == Goal::Live && !running.forced => {
                running.cancel.store(true, Ordering::Relaxed);
                self.live.again.get_or_insert(false);
                false
            }
            Some(_) => false,
        }
    }

    /// 数式を組み終えたので、待たせていた更新を始める。
    pub(crate) fn resume(&mut self, cx: &mut Context<Self>) {
        if self.building.is_none()
            && let Some(forced) = self.live.again.take()
        {
            self.wait(QUIET, forced, cx);
        }
    }

    pub fn is_building(&self) -> bool {
        self.building.is_some()
    }

    /// 作っているものの進みぐあい。
    pub fn working(&self) -> Option<Working> {
        let running = self.building.as_ref()?;
        let place = match running.goal {
            Goal::Output => Place::Dialog,
            _ if running.forced || self.built.is_none() => Place::Card,
            _ => Place::Edge,
        };
        Some(Working {
            id: running.id,
            place,
            started: running.started,
            stages: running.stages.clone(),
            past: self.past.expect(running.goal),
        })
    }

    /// PDF の上に出す、短い知らせ。
    pub fn pdf_notice(&self) -> Option<&'static str> {
        match &self.building {
            Some(_) => None,
            None => (self.is_stale() && self.live.wait.is_none()).then_some("変更前の PDF です"),
        }
    }

    pub fn stop(&mut self) {
        self.live.wait = None;
        self.live.again = None;
        if let Some(running) = self.building.take() {
            running.cancel.store(true, Ordering::Relaxed);
        }
        self.export = Export::Idle;
    }

    /// 画像やコードが外で変わったら、組み直す。本文も見る。
    pub(crate) fn watch(&mut self, cx: &mut Context<Self>) {
        let Some(project) = &self.project else { return };
        let folder = project.folder.clone();
        let root = project.root().unwrap_or_default().to_owned();
        self.live.watch = Some(cx.spawn(async move |this, cx| {
            let mut known = None;
            loop {
                if this.update(cx, |this, cx| this.look(cx)).is_err() {
                    return;
                }
                let (folder, root) = (folder.clone(), root.clone());
                let start = Instant::now();
                let now =
                    cx.background_spawn(async move { live::state(&folder, &root).ok() }).await;
                let time = start.elapsed();
                if now.is_some() && known.is_some() && now != known {
                    let changed = this.update(cx, |this, cx| {
                        if let Some(project) = &mut this.project
                            && let Err(error) = project.scan()
                        {
                            log::error!("フォルダを見直せない: {error}");
                        }
                        this.check();
                        this.live.too_large = false;
                        this.changed(cx);
                        cx.notify();
                    });
                    if changed.is_err() {
                        return;
                    }
                }
                known = now.or(known);
                // 大きなフォルダでは、見る回数を減らす。
                cx.background_executor().timer(WATCH.max(time * 20)).await;
            }
        }));
    }

    /// 前に作った PDF があれば、開いてすぐに出す。
    pub(crate) fn load_old_pdf(&mut self, cx: &mut Context<Self>) {
        let Some(project) = &self.project else { return };
        let Some(root) = project.root() else { return };
        let files = project.reachable();
        let revisions = revisions(project);
        let (folder, root) = (project.folder.clone(), root.to_owned());
        let place = folder.clone();
        let work = cx.background_spawn(async move { old_pdf(&place, &root, &files) });
        cx.spawn(async move |this, cx| {
            let old = work.await;
            let _ = this.update(cx, |this, cx| {
                let same = this.project.as_ref().is_some_and(|p| p.folder == folder);
                if !same || this.built.is_some() {
                    return;
                }
                let fresh = old.as_ref().is_some_and(|(.., fresh)| *fresh);
                if let Some((pdf, sync, folder, _)) = old {
                    let revisions = fresh.then_some(revisions);
                    this.built = Some(Built { pdf, sync, folder, revisions, run: 0 });
                    cx.emit(Event::PdfChanged);
                    cx.notify();
                }
                if !fresh {
                    this.changed(cx);
                }
            });
        })
        .detach();
    }

    // ---- 出力 ----

    /// 出力の前に確かめてもらうもの。
    pub fn export_warnings(&self) -> Vec<Diagnostic> {
        let matters = |found: &&Diagnostic| {
            matches!(found.rule.as_str(), "reference" | "citation" | "missing-file")
                || (matches!(found.origin, Origin::Template(_))
                    && found.severity == Severity::Error)
        };
        self.found.iter().filter(matters).cloned().collect()
    }

    /// 保存して、空の状態から組み、選んだ場所に置く。置くのは、問題が増えていないときだけ。
    pub fn export(&mut self, chosen: output::Settings, overwrite: bool, cx: &mut Context<Self>) {
        if matches!(self.export, Export::Running) {
            return;
        }
        self.stop();
        if self.is_unchecked() {
            self.check();
        }
        let ready = self.job().and_then(|job| {
            if self.save(cx) { Ok(job) } else { Err(self.notice.take().unwrap_or_default()) }
        });
        let mut job = match ready {
            Ok(job) => job,
            Err(message) => return cx.emit(Event::Exported(Err(message))),
        };
        self.warned = self.export_warnings();
        self.overwrite = overwrite;
        let clean = chosen.clean;
        if let Some(project) = &mut self.project {
            project.settings.output = chosen;
        }
        job.recipe.max_runs = 8;
        self.export = Export::Running;
        self.launch(job, Goal::Output, None, Some(clean), true, cx);
    }

    /// 出力をやめる。
    pub fn cancel_export(&mut self, cx: &mut Context<Self>) {
        if matches!(self.export, Export::Running) {
            self.stop();
            self.changed(cx);
        }
        self.export = Export::Idle;
        cx.notify();
    }

    /// 組んで初めてわかった問題があれば、置く前に見せる。
    fn review(&mut self, made: Made, cx: &mut Context<Self>) {
        let known = |found: &Diagnostic| self.warned.iter().any(|w| w.message == found.message);
        let found: Vec<Diagnostic> =
            self.compiled.iter().filter(|d| is_reference(d) && !known(d)).cloned().collect();
        let blocked = !found.is_empty();
        self.export = Export::Ready { made, found };
        if blocked {
            cx.notify();
        } else {
            self.place(self.overwrite, cx);
        }
    }

    /// 組み終わったものを置く。
    pub fn place(&mut self, overwrite: bool, cx: &mut Context<Self>) {
        let Export::Ready { made, .. } = &self.export else { return };
        let Some(project) = &mut self.project else { return };
        let (folder, name) = target(&project.settings.output, &project.folder, project.root());
        let settings = &mut project.settings.output;
        if !overwrite && output::overwrites(settings, &folder, &name) {
            return cx.emit(Event::Exported(Err("同じ名前のファイルがあります".into())));
        }
        let result = made.place(settings, &folder, &name);
        if let Err(error) = project.save_settings() {
            log::error!("文書の設定を保存できない: {error}");
        }
        if result.is_ok() {
            let counts = Counts::of(&self.compiled);
            if let Err(error) = compare::keep(&project.folder, Base::Output, made.pdf(), counts) {
                log::error!("比べる PDF を残せない: {error}");
            }
        }
        match result {
            Ok(path) => {
                self.export = Export::Idle;
                cx.emit(Event::Exported(Ok(path)));
            }
            Err(error) => {
                log::error!("PDF を置けない: {error}");
                let why = "PDF を置けません。ほかのアプリで開いていないか確かめてください";
                cx.emit(Event::Exported(Err(why.into())));
            }
        }
        cx.notify();
    }
}

/// 最初に読むファイルのあるフォルダ。
pub fn beside(folder: &Path, root: Option<&str>) -> PathBuf {
    match root.and_then(|root| root.rsplit_once('/')) {
        // 「/」が混ざると、エクスプローラーで開けない。
        Some((inside, _)) => {
            inside.split('/').fold(folder.to_owned(), |path, name| path.join(name))
        }
        None => folder.to_owned(),
    }
}

/// 出力する場所と、拡張子のない名前。場所は、選んでいなければ最初に読むファイルの隣。
pub fn target(settings: &output::Settings, folder: &Path, root: Option<&str>) -> (PathBuf, String) {
    let stem = Path::new(root.unwrap_or("main")).file_stem().map(|s| s.to_string_lossy());
    let name = settings.name.clone().or(stem.map(|s| s.into_owned())).unwrap_or_default();
    (settings.folder.clone().unwrap_or_else(|| beside(folder, root)), name)
}

fn is_reference(found: &Diagnostic) -> bool {
    matches!(found.rule.as_str(), "tex-reference" | "tex-citation")
}

type Old = (Pdf, Option<Arc<Sync>>, PathBuf, bool);

/// 前に作った PDF。いまの本文と同じものを先に選ぶ。最後の値は、同じかどうか。
fn old_pdf(folder: &Path, root: &str, files: &[String]) -> Option<Old> {
    let time = |path: &Path| std::fs::metadata(path).and_then(|data| data.modified()).ok();
    let newer = |base: &Path, made: SystemTime| {
        files.iter().all(|file| time(&base.join(file)).is_some_and(|written| written <= made))
    };
    let pdf = Path::new(root).with_extension("pdf");
    let built = |base: &Path| {
        let name = pdf.file_name().unwrap_or_default();
        base.join(&pdf).with_file_name(DATA).join("build").join(name)
    };
    let live = live::folder(folder);
    let mut found: Vec<(bool, SystemTime, PathBuf, PathBuf, PathBuf)> = Vec::new();
    let shown = built(&live);
    if let Some(made) = time(&shown) {
        let fresh = live::is_same(folder, files) && newer(&live, made);
        found.push((fresh, made, shown.clone(), shown, live));
    }
    let placed = folder.join(&pdf);
    if let Some(made) = time(&placed) {
        found.push((newer(folder, made), made, placed, built(folder), folder.to_owned()));
    }
    let (fresh, _, path, beside, base) =
        found.into_iter().max_by_key(|found| (found.0, found.1))?;
    let pdf = Pdf::load(&std::fs::read(path).ok()?).ok()?;
    let sync = Sync::load(&beside.with_extension("synctex.gz")).ok().map(Arc::new);
    Some((pdf, sync, base, fresh))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pdf_goes_beside_the_root() {
        let mut settings = output::Settings::default();
        let place = |settings: &_, root| target(settings, Path::new("C:/a"), Some(root));
        assert_eq!(place(&settings, "main.tex"), ("C:/a".into(), "main".into()));
        assert_eq!(place(&settings, "tex/b/r.tex"), ("C:/a/tex/b".into(), "r".into()));
        let shown = beside(Path::new(r"C:\a"), Some("tex/b/r.tex")).display().to_string();
        assert_eq!(shown, r"C:\a\tex\b");
        settings.folder = Some("D:/out".into());
        assert_eq!(place(&settings, "tex/b/r.tex").0, PathBuf::from("D:/out"));
    }
}
