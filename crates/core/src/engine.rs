//! TeX の実行。決められた名前のプログラムだけを、作業用フォルダに出力させて動かす。

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::project::{self, DATA, digest};

/// 文書を組むエンジン。
pub const ENGINES: &[&str] = &["lualatex", "xelatex", "pdflatex", "platex", "uplatex", "tectonic"];
/// 途中の工程で動かしてよいもの。
pub const TOOLS: &[&str] =
    &["dvipdfmx", "pbibtex", "upbibtex", "bibtex", "biber", "mendex", "upmendex", "makeindex"];
/// 画像の大きさを調べるもの。このアプリだけが使い、テンプレートからは選べない。
const MEASURE: &str = "extractbb";

pub fn is_allowed_program(name: &str) -> bool {
    ENGINES.contains(&name) || TOOLS.contains(&name)
}

/// テンプレートが足してよい起動引数。外部の実行や書き込み先の変更はここに含めない。
pub fn is_allowed_argument(argument: &str) -> bool {
    matches!(
        argument,
        "-kanji=sjis"
            | "-kanji=utf8"
            | "-kanji=euc"
            | "-kanji=jis"
            | "-guess-input-enc"
            | "-no-guess-input-enc"
            | "-p"
            | "a4"
            | "a4paper"
    )
}

pub const ENVIRONMENT: &[&str] = &["TEXINPUTS", "BIBINPUTS", "BSTINPUTS"];

/// 組み方。テンプレートのマニフェストから作る。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recipe {
    pub engine: String,
    pub arguments: Vec<String>,
    /// DVI を PDF にするプログラム。
    pub driver: Option<String>,
    pub bibliography: Option<String>,
    pub environment: BTreeMap<String, String>,
    pub shell_escape: bool,
    /// 参照がそろうまで繰り返す回数の上限。
    pub max_runs: u32,
}

impl Recipe {
    pub fn new(engine: &str) -> Self {
        let dvi = matches!(engine, "platex" | "uplatex");
        Self {
            engine: engine.to_owned(),
            arguments: Vec::new(),
            driver: dvi.then(|| "dvipdfmx".to_owned()),
            bibliography: None,
            environment: BTreeMap::new(),
            shell_escape: false,
            max_runs: 4,
        }
    }

    /// 動かすのに要るプログラム。
    pub fn programs(&self) -> Vec<&str> {
        let mut programs = vec![self.engine.as_str()];
        programs.extend(self.driver.as_deref());
        programs
    }
}

/// 文書クラスの書き方や `% !TeX program` から、合うエンジンを推定する。
pub fn guess(root: &str) -> Option<&'static str> {
    for line in root.lines().take(20) {
        let line = line.to_ascii_lowercase();
        if let Some(rest) = line.trim_start().strip_prefix('%')
            && rest.contains("!tex")
            && rest.contains("program")
            && let Some((_, name)) = rest.split_once('=')
        {
            return ENGINES.iter().copied().find(|engine| *engine == name.trim());
        }
    }
    let class = root.lines().find(|line| line.trim_start().starts_with("\\documentclass"))?;
    let has = |word: &str| class.contains(word);
    if has("lualatex") || has("{ltj") || has("{jlreq}") {
        Some("lualatex")
    } else if has("xelatex") {
        Some("xelatex")
    } else if has("uplatex") || has("{ujarticle") || has("{ujreport") || has("{ujbook") {
        Some("uplatex")
    } else if has("{jarticle") || has("{jreport") || has("{jbook") || has("{js") || has("platex") {
        Some("platex")
    } else {
        None
    }
}

/// 見つかったプログラム。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Toolchain {
    programs: BTreeMap<String, PathBuf>,
}

impl Toolchain {
    /// 指定のフォルダ、PATH、よくある導入先の順に探す。
    pub fn detect(chosen: Option<&Path>) -> Self {
        let mut folders: Vec<PathBuf> = chosen.map(Path::to_owned).into_iter().collect();
        if let Some(path) = std::env::var_os("PATH") {
            // 相対の項目は、文書のフォルダにある exe を拾うおそれがある。
            folders.extend(std::env::split_paths(&path).filter(|folder| folder.is_absolute()));
        }
        if let Ok(years) = fs::read_dir("C:/texlive") {
            let mut years: Vec<_> = years.flatten().map(|year| year.path()).collect();
            years.sort();
            folders.extend(years.into_iter().rev().map(|year| year.join("bin/windows")));
        }
        for (variable, rest) in [
            ("LOCALAPPDATA", "Programs/MiKTeX/miktex/bin/x64"),
            ("ProgramFiles", "MiKTeX/miktex/bin/x64"),
        ] {
            if let Some(base) = std::env::var_os(variable) {
                folders.push(PathBuf::from(base).join(rest));
            }
        }
        let mut programs = BTreeMap::new();
        for name in ENGINES.iter().chain(TOOLS).chain([&MEASURE]) {
            let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
            if let Some(found) =
                folders.iter().map(|folder| folder.join(&file)).find(|path| path.is_file())
            {
                programs.insert((*name).to_owned(), found);
            }
        }
        Self { programs }
    }

    pub fn get(&self, name: &str) -> Option<&Path> {
        self.programs.get(name).map(PathBuf::as_path)
    }

    pub fn is_empty(&self) -> bool {
        self.programs.is_empty()
    }

    pub fn missing(&self, recipe: &Recipe) -> Vec<String> {
        recipe
            .programs()
            .into_iter()
            .filter(|name| self.get(name).is_none())
            .map(str::to_owned)
            .collect()
    }
}

#[derive(Clone, Debug)]
pub struct Job {
    pub folder: PathBuf,
    /// プロジェクトから見たルート文書。
    pub root: String,
    pub recipe: Recipe,
    pub tools: Toolchain,
    /// 入力に合わせて組む。優先度を下げ、1回だけ動かす。
    pub quick: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Step {
    pub program: String,
    pub code: Option<i32>,
    pub output: String,
}

#[derive(Clone, Debug, Default)]
pub struct Outcome {
    pub steps: Vec<Step>,
    pub log: String,
    /// 作れたときだけ入る。
    pub pdf: Option<PathBuf>,
    pub synctex: Option<PathBuf>,
    pub time: Duration,
    pub canceled: bool,
    /// 参照が変わり、もう一度組めば PDF も変わる。
    pub unsettled: bool,
}

impl Outcome {
    pub fn success(&self) -> bool {
        self.pdf.is_some()
    }
}

#[derive(Debug)]
pub enum RunError {
    Missing(Vec<String>),
    NotAllowed(String),
    Io(io::Error),
}

impl std::fmt::Display for RunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing(names) => write!(f, "{} が見つかりません", names.join("、")),
            Self::NotAllowed(name) => write!(f, "「{name}」は使えません"),
            Self::Io(error) => write!(f, "TeX を動かせません（{error}）"),
        }
    }
}

impl From<io::Error> for RunError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

const TIME_LIMIT: Duration = Duration::from_secs(300);
const MAX_OUTPUT: u64 = 8 * 1024 * 1024;

/// 組む。時間がかかるので、画面とは別のスレッドで呼ぶこと。
pub fn run(job: &Job, cancel: &Arc<AtomicBool>) -> Result<Outcome, RunError> {
    run_with(job, cancel, &|_| {})
}

/// プログラムを動かす前に、毎回その名前を `begin` に渡す。
pub fn run_with(
    job: &Job,
    cancel: &Arc<AtomicBool>,
    begin: &dyn Fn(&str),
) -> Result<Outcome, RunError> {
    let recipe = &job.recipe;
    for name in recipe.programs().into_iter().chain(recipe.bibliography.as_deref()) {
        if !is_allowed_program(name) {
            return Err(RunError::NotAllowed(name.to_owned()));
        }
    }
    if let Some(bad) = recipe.arguments.iter().find(|argument| !is_allowed_argument(argument)) {
        return Err(RunError::NotAllowed(bad.clone()));
    }
    if let Some(bad) = recipe.environment.keys().find(|name| !ENVIRONMENT.contains(&name.as_str()))
    {
        return Err(RunError::NotAllowed(bad.clone()));
    }
    let missing = job.tools.missing(recipe);
    if !missing.is_empty() {
        return Err(RunError::Missing(missing));
    }

    let started = Instant::now();
    let (root_folder, root_file) = match job.root.rsplit_once('/') {
        Some((folder, file)) => (job.folder.join(folder), file),
        None => (job.folder.clone(), job.root.as_str()),
    };
    let stem = root_file.rsplit_once('.').map_or(root_file, |(stem, _)| stem);
    let build = root_folder.join(DATA).join("build");
    fs::create_dir_all(&build)?;
    mirror_folders(&root_folder, &build)?;
    let made = |extension: &str| build.join(format!("{stem}.{extension}"));
    let relative = format!("{DATA}/build");

    let mut outcome = Outcome::default();
    let runner = Runner { job, folder: &root_folder, cancel, started, begin };
    let intermediate = made(if recipe.driver.is_some() { "dvi" } else { "pdf" });
    // 前に作ったものを、今回の成功と取り違えないようにする。
    for path in [&intermediate, &made("pdf")] {
        if path.exists() {
            fs::remove_file(path)?;
        }
    }

    let mut arguments: Vec<String> = Vec::new();
    if recipe.engine == "tectonic" {
        arguments
            .extend(["-X", "compile", "--synctex", "--keep-logs", "--outdir"].map(String::from));
        arguments.push(relative.clone());
        if !recipe.shell_escape {
            arguments.push("--untrusted".into());
        }
    } else {
        arguments.extend(
            ["-interaction=nonstopmode", "-file-line-error", "-synctex=1"].map(String::from),
        );
        arguments
            .push(if recipe.shell_escape { "-shell-escape" } else { "-no-shell-escape" }.into());
        arguments.push(format!("-output-directory={relative}"));
        arguments.extend(
            recipe
                .arguments
                .iter()
                .filter(|a| a.starts_with("-kanji") || a.contains("guess"))
                .cloned(),
        );
    }
    arguments.push(root_file.to_owned());

    let mut state = auxiliary(&build);
    let mut bibliography_done = false;
    let limit =
        if recipe.engine == "tectonic" || job.quick { 1 } else { recipe.max_runs.clamp(1, 8) };
    let mut good = false;
    forget_sizes(&root_folder, &build);
    for number in 0..limit {
        let mut step = runner.run(&recipe.engine, &arguments)?;
        // DVI を作る TeX は、画像の大きさを自分では読めない。外部の実行を許さずに、調べて渡す。
        if number == 0
            && recipe.driver.is_some()
            && step.code.is_some_and(|code| code != 0)
            && let Ok(log) = fs::read(made("log"))
            && runner.measure(&build, &readable(&log))
        {
            outcome.steps.push(step);
            step = runner.run(&recipe.engine, &arguments)?;
        }
        good = step.code == Some(0);
        let ran = step.code.is_some();
        outcome.steps.push(step);
        if !ran {
            outcome.canceled = true;
            break;
        }
        // 致命的な失敗は、繰り返しても直らない。
        if !intermediate.exists() {
            break;
        }
        let mut again = false;
        if let Some(program) = recipe.bibliography.as_deref().filter(|_| !bibliography_done)
            && fs::read(made("aux")).is_ok_and(|aux| contains(&aux, b"\\bibdata"))
            && job.tools.get(program).is_some()
            && (!job.quick
                || auxiliary(&build) != state
                || !is_newer(&made("bbl"), &made("aux"), &root_folder))
        {
            bibliography_done = true;
            outcome.steps.push(runner.run(program, &[format!("{relative}/{stem}")])?);
            again = true;
        }
        let now = auxiliary(&build);
        outcome.unsettled = (now != state || again) && recipe.engine != "tectonic";
        if !outcome.unsettled {
            break;
        }
        state = now;
    }

    if let Some(driver) = recipe.driver.as_deref()
        && intermediate.exists()
        && !outcome.canceled
    {
        let arguments =
            ["-o".to_owned(), format!("{relative}/{stem}.pdf"), format!("{relative}/{stem}.dvi")];
        let step = runner.run(driver, &arguments)?;
        outcome.canceled |= step.code.is_none();
        good &= step.code == Some(0);
        outcome.steps.push(step);
    }

    outcome.log = fs::read(made("log")).map(|bytes| readable(&bytes)).unwrap_or_default();
    let pdf = made("pdf");
    // エラーがあっても PDF ができることがある。完成とはみなさず、エラーとして伝える。
    if good && !outcome.canceled && pdf.is_file() {
        outcome.pdf = Some(pdf);
        outcome.synctex = Some(made("synctex.gz")).filter(|path| path.is_file());
    }
    outcome.time = started.elapsed();
    Ok(outcome)
}

/// 文献の一覧が、元の `.bib` より新しいか。
fn is_newer(list: &Path, aux: &Path, folder: &Path) -> bool {
    let time = |path: &Path| fs::metadata(path).and_then(|data| data.modified()).ok();
    let Some(made) = time(list) else { return false };
    let aux = fs::read(aux).map(|bytes| readable(&bytes)).unwrap_or_default();
    let names = aux.lines().filter_map(|line| line.strip_prefix("\\bibdata{")?.strip_suffix('}'));
    names
        .flat_map(|names| names.split(','))
        .filter_map(|name| time(&folder.join(name).with_extension("bib")))
        .all(|written| written <= made)
}

struct Runner<'a> {
    job: &'a Job,
    folder: &'a Path,
    cancel: &'a AtomicBool,
    started: Instant,
    begin: &'a dyn Fn(&str),
}

impl Runner<'_> {
    /// 途中で止めたときは `code` が `None` になる。
    fn run(&self, program: &str, arguments: &[String]) -> Result<Step, RunError> {
        let path = self
            .job
            .tools
            .get(program)
            .ok_or_else(|| RunError::Missing(vec![program.to_owned()]))?;
        (self.begin)(program);
        let mut command = Command::new(path);
        command
            .args(arguments)
            .current_dir(self.folder)
            // ログの行を途中で折り返させない。
            .env("max_print_line", "100000")
            .env("error_line", "254")
            .env("half_error_line", "238");
        // latexminted など、TeX から呼ばれるものは同じフォルダにある。利用者の PATH は変えない。
        if let Some(folder) = path.parent() {
            let rest = std::env::var_os("PATH").unwrap_or_default();
            let folders = std::iter::once(folder.to_owned()).chain(std::env::split_paths(&rest));
            if let Ok(joined) = std::env::join_paths(folders) {
                command.env("PATH", joined);
            }
        }
        for (name, value) in &self.job.recipe.environment {
            command.env(name, value);
        }
        let (code, output) = execute(command, self.job.quick, self.cancel, self.started)?;
        Ok(Step { program: program.to_owned(), code, output: readable(&output) })
    }

    /// ログで大きさがわからないと言われた画像を調べ、TeX が読む所に置く。1つでも置けたら `true`。
    fn measure(&self, build: &Path, log: &str) -> bool {
        let Some(program) = self.job.tools.get(MEASURE) else { return false };
        let mut wanted: Vec<(PathBuf, PathBuf)> = Vec::new();
        for (name, image) in unmeasured(log) {
            let image = self.folder.join(image);
            // TeX は、出力先から見た同じ名前を読む。作業用のフォルダの外には書かない。
            let (place, name) = match name.strip_prefix("../") {
                Some(rest) => (build.parent().unwrap_or(build), rest),
                None => (build, name),
            };
            let Some(name) = project::join("", name).filter(|_| !name.contains("..")) else {
                continue;
            };
            let target = with_end(&place.join(name), "xbb");
            if image.is_file() && !wanted.iter().any(|(_, known)| *known == target) {
                wanted.push((image, target));
            }
        }
        let (folder, quick, cancel, started) =
            (self.folder, self.job.quick, self.cancel, self.started);
        let one = |image: &Path, target: &Path| -> io::Result<()> {
            let mut command = Command::new(program);
            // 「-」で始まる名前を、指定と取り違えさせない。
            let inside = image.strip_prefix(folder).unwrap_or(image);
            command.arg("-O").arg(Path::new(".").join(inside)).current_dir(folder);
            let (_, output) = execute(command, quick, cancel, started)?;
            let output = String::from_utf8_lossy(&output);
            let size: Vec<_> =
                output.lines().filter(|line| line.contains("BoundingBox:")).collect();
            if size.is_empty() {
                return Err(io::Error::other("大きさがわからない"));
            }
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(target, size.join("\n") + "\n")?;
            // 画像が替わったことを、更新日時の違いで見分ける。
            let time = fs::metadata(image)?.modified()?;
            fs::File::options().write(true).open(target)?.set_modified(time)
        };
        let mut placed = false;
        for group in wanted.chunks(4) {
            std::thread::scope(|scope| {
                let works: Vec<_> = group
                    .iter()
                    .map(|(image, target)| scope.spawn(|| one(image, target)))
                    .collect();
                // 調べられなかったものは、TeX のエラーとしてそのまま伝わる。
                for work in works {
                    placed |= matches!(work.join(), Ok(Ok(())));
                }
            });
        }
        placed
    }
}

/// 大きさを調べられる画像。
const IMAGES: &[&str] = &["pdf", "ai", "png", "jpg", "jpeg", "jp2", "bmp"];

fn with_end(base: &Path, end: &str) -> PathBuf {
    let mut name = base.as_os_str().to_owned();
    name.push(".");
    name.push(end);
    name.into()
}

/// 大きさがわからなかった画像の、拡張子のない名前と、ファイルの名前。
fn unmeasured(log: &str) -> Vec<(&str, &str)> {
    let mut found = Vec::new();
    let mut waiting = None;
    for line in log.lines() {
        if let Some((_, rest)) = line.split_once("Cannot determine size of graphic in ")
            && let Some((name, _)) = rest.split_once(".xbb (no BoundingBox)")
        {
            waiting = Some(name);
        } else if let Some(rest) = line.strip_prefix("File: ")
            && let Some((image, _)) = rest.split_once(" Graphic file (type ")
            && let Some(name) = waiting.take_if(|name| image.starts_with(*name))
        {
            found.push((name, image));
        }
    }
    found
}

/// 替わったか、なくなった画像の大きさを忘れる。
fn forget_sizes(folder: &Path, build: &Path) {
    let time = |path: &Path| fs::metadata(path).and_then(|data| data.modified()).ok();
    let mut places = vec![(build.to_owned(), folder.to_owned())];
    // `../` で始まる画像の大きさは、`build` の隣にある。
    if let Some(data) = build.parent() {
        places.push((data.to_owned(), folder.join("..")));
    }
    while let Some((place, images)) = places.pop() {
        for entry in fs::read_dir(&place).into_iter().flatten().flatten() {
            let (path, name) = (entry.path(), entry.file_name());
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                let ours = ["build", "live", "history", "compare"].iter().any(|own| name == *own);
                if !(ours && Some(place.as_path()) == build.parent()) {
                    places.push((path, images.join(name)));
                }
            } else if path.extension().is_some_and(|end| end == "xbb") {
                let base = images.join(name).with_extension("");
                let mut known = IMAGES.iter().map(|end| with_end(&base, end));
                let image = known.find(|path| path.is_file());
                // 拡張子だけが違う画像があると、どちらの大きさかわからない。毎回調べ直す。
                let single = !known.any(|path| path.is_file());
                if !single || image.and_then(|image| time(&image)) != time(&path) {
                    let _ = fs::remove_file(&path);
                }
            }
        }
    }
}

/// 終わるまで待つ。途中で止めたときは、番号が `None` になる。
fn execute(
    mut command: Command,
    quick: bool,
    cancel: &AtomicBool,
    started: Instant,
) -> io::Result<(Option<i32>, Vec<u8>)> {
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const BELOW_NORMAL: u32 = 0x4000;
        let priority = if quick { BELOW_NORMAL } else { 0 };
        command.creation_flags(CREATE_NO_WINDOW | priority);
    }
    let mut child = command.spawn()?;
    let readers = [
        child.stdout.take().map(|pipe| collect(Box::new(pipe))),
        child.stderr.take().map(|pipe| collect(Box::new(pipe))),
    ];
    let code = loop {
        if let Some(status) = child.try_wait()? {
            break status.code().or(Some(-1));
        }
        if cancel.load(Ordering::Relaxed) || started.elapsed() > TIME_LIMIT {
            stop(&mut child);
            break None;
        }
        std::thread::sleep(Duration::from_millis(15));
    };
    let mut output = Vec::new();
    for reader in readers.into_iter().flatten() {
        output.extend(reader.join().unwrap_or_default());
    }
    Ok((code, output))
}

fn collect(mut pipe: Box<dyn Read + Send>) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = pipe.by_ref().take(MAX_OUTPUT).read_to_end(&mut bytes);
        // 残りは捨てて読み切り、相手を待たせない。
        let _ = io::copy(&mut pipe, &mut io::sink());
        bytes
    })
}

/// 自分が始めたプロセスと、その子を止める。
fn stop(child: &mut std::process::Child) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = Command::new("taskkill")
            .args(["/T", "/F", "/PID", &child.id().to_string()])
            .creation_flags(0x0800_0000)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// `\include` の出力先が要るので、文書のフォルダと同じ形を作る。
fn mirror_folders(from: &Path, to: &Path) -> io::Result<()> {
    for entry in fs::read_dir(from)?.flatten() {
        let name = entry.file_name();
        if entry.file_type()?.is_dir() && !name.to_string_lossy().starts_with('.') {
            let target = to.join(&name);
            fs::create_dir_all(&target)?;
            mirror_folders(&entry.path(), &target)?;
        }
    }
    Ok(())
}

/// 次の実行で読まれるファイルの中身。変わらなくなったら、参照はそろっている。
fn auxiliary(build: &Path) -> BTreeMap<PathBuf, [u8; 32]> {
    let mut found = BTreeMap::new();
    let mut folders = vec![build.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                folders.push(path);
            } else if path
                .extension()
                .is_some_and(|e| ["aux", "toc", "lof", "lot", "out", "bbl"].iter().any(|k| e == *k))
                && let Ok(bytes) = fs::read(&path)
            {
                found.insert(path, digest(&bytes));
            }
        }
    }
    found
}

fn contains(bytes: &[u8], needle: &[u8]) -> bool {
    bytes.windows(needle.len()).any(|window| window == needle)
}

/// 行ごとに文字コードを決める。pLaTeX のログには、ほかの文字コードの行が混ざることがある。
fn readable(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len());
    for line in bytes.split_inclusive(|byte| *byte == b'\n') {
        match std::str::from_utf8(line) {
            Ok(line) => text.push_str(line),
            Err(_) => match crate::encoding::Encoding::ShiftJis.decode(line) {
                Some(line) => text.push_str(&line),
                None => text.push_str(&String::from_utf8_lossy(line)),
            },
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guesses_the_engine_from_the_source() {
        assert_eq!(guess("% !TeX program = lualatex\n\\documentclass{x}"), Some("lualatex"));
        assert_eq!(guess("\\documentclass[a4paper]{jarticle}"), Some("platex"));
        assert_eq!(guess("\\documentclass[xelatex,ja=standard]{bxjsreport}"), Some("xelatex"));
        assert_eq!(guess("\\documentclass{article}"), None);
        assert_eq!(guess("% !TeX program = evil.exe\n\\documentclass{x}"), None);
    }

    #[test]
    fn refuses_what_a_template_must_not_run() {
        let mut recipe = Recipe::new("cmd");
        let job = |recipe: &Recipe| Job {
            folder: ".".into(),
            root: "a.tex".into(),
            recipe: recipe.clone(),
            tools: Toolchain::default(),
            quick: false,
        };
        let cancel = Arc::default();
        assert!(matches!(run(&job(&recipe), &cancel), Err(RunError::NotAllowed(_))));
        recipe = Recipe::new("lualatex");
        recipe.arguments.push("-shell-escape".into());
        assert!(matches!(run(&job(&recipe), &cancel), Err(RunError::NotAllowed(_))));
        recipe = Recipe::new("platex");
        recipe.environment.insert("PATH".into(), "x".into());
        assert!(matches!(run(&job(&recipe), &cancel), Err(RunError::NotAllowed(_))));
        recipe = Recipe::new("platex");
        let missing = run(&job(&recipe), &cancel);
        assert!(
            matches!(missing, Err(RunError::Missing(names)) if names == ["platex", "dvipdfmx"])
        );
    }
}
