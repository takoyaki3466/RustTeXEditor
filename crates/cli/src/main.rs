//! エージェント向けの窓口。引数と入出力だけを受け持ち、編集と検査はすべて te-core に任せる。

mod view;

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use serde_json::{Value, json};
use te_core::compile::Built;
use te_core::desk::Desk;
use te_core::elements::Kind;
use te_core::gate::{self, Fault};
use te_core::operations;
use te_core::place::{Machine, Paths};
use te_core::session::{self, Failure, Session};
use te_core::template::Library;

/// 失敗の種類と、終了コード。
enum Stop {
    Core(Failure),
    /// 正本と食い違っているので、書かずに止めた。
    Usage(String),
}

impl From<Failure> for Stop {
    fn from(failure: Failure) -> Self {
        Self::Core(failure)
    }
}

type Result<T> = std::result::Result<T, Stop>;

fn usage<T>(hint: impl Into<String>) -> Result<T> {
    Err(Stop::Usage(hint.into()))
}

/// 命令の結果。書き出す文字と、終了コード。
struct Answer {
    text: String,
    code: u8,
}

impl Answer {
    fn text(text: String) -> Self {
        Self { text, code: 0 }
    }

    fn json(value: &Value) -> Self {
        Self::text(value.to_string())
    }
}

/// 引数。`-` で始まるものと、そうでないものに分ける。
#[derive(Default)]
struct Args {
    folder: Option<PathBuf>,
    command: String,
    names: Vec<String>,
    file: Option<PathBuf>,
    within: Option<String>,
    /// この文字を含む要素だけにする。
    find: Option<String>,
    flags: Vec<String>,
}

const FLAGS: &[(&str, &[&str])] = &[
    ("map", &["--json"]),
    ("show", &["--json", "--tex"]),
    ("do", &["--build", "--commit"]),
    ("check", &["-v"]),
    ("status", &[]),
    ("diff", &["--json"]),
    ("undo", &[]),
    ("reset", &[]),
    ("rebase", &[]),
    ("commit", &["--build"]),
    ("build", &["--main", "--log"]),
    ("help", &[]),
];

impl Args {
    fn read(all: impl Iterator<Item = String>) -> Result<Self> {
        let mut args = Self::default();
        let mut all = all.peekable();
        while let Some(arg) = all.next() {
            let mut value = || all.next().map_or_else(|| usage(format!("{arg} の後がない")), Ok);
            match arg.as_str() {
                "-C" => args.folder = Some(value()?.into()),
                "-f" => args.file = Some(value()?.into()),
                "--in" => args.within = Some(value()?),
                "--find" => args.find = Some(value()?),
                "-h" | "--help" => args.names.insert(0, "help".into()),
                flag if flag.starts_with('-') && flag.len() > 1 => args.flags.push(arg),
                _ => args.names.push(arg),
            }
        }
        args.command = if args.names.is_empty() { "help".into() } else { args.names.remove(0) };
        let Some((_, known)) = FLAGS.iter().find(|(name, _)| *name == args.command) else {
            return usage(format!("{} は知らない命令。texed help で確かめる", args.command));
        };
        if let Some(flag) = args.flags.iter().find(|flag| !known.contains(&flag.as_str())) {
            return usage(format!("{flag} は {} に使えない", args.command));
        }
        if args.file.is_some() && args.command != "do" {
            return usage("-f は do に使う");
        }
        if args.within.is_some() && args.command != "map" {
            return usage("--in は map に使う");
        }
        if args.find.is_some() && !matches!(args.command.as_str(), "map" | "show") {
            return usage("--find は map と show に使う");
        }
        if args.find.as_deref() == Some("") {
            return usage("--find の後に、探す文字を書く");
        }
        Ok(args)
    }

    fn has(&self, flag: &str) -> bool {
        self.flags.iter().any(|known| known == flag)
    }

    /// 名前を取らない命令に、余りがないか。
    fn alone(&self) -> Result<()> {
        match self.names.first() {
            Some(name) => usage(format!("{name} は {} に使えない", self.command)),
            None => Ok(()),
        }
    }

    fn project(&self) -> Result<PathBuf> {
        let from = match &self.folder {
            Some(folder) => folder.clone(),
            None => std::env::current_dir().map_err(Failure::from)?,
        };
        let full = from.canonicalize().map_err(Failure::from)?;
        if let Some(found) = session::locate(&full) {
            return Ok(found);
        }
        // まだ画面で開いたことのない文書も、フォルダを指せば使える。
        let has_tex = std::fs::read_dir(&full).map_err(Failure::from)?.flatten().any(|entry| {
            entry.path().extension().is_some_and(|extension| extension.eq_ignore_ascii_case("tex"))
        });
        if has_tex {
            Ok(full)
        } else {
            usage("TeX の文書が見つからない。-C でフォルダを指定する")
        }
    }
}

fn fault(fault: &Fault) -> Value {
    let mut value = serde_json::Map::new();
    if let Some(i) = fault.i {
        value.insert("i".into(), i.into());
    }
    value.insert("code".into(), fault.code.clone().into());
    if let Some(id) = &fault.id {
        value.insert("id".into(), id.clone().into());
    }
    if !fault.hint.is_empty() {
        value.insert("hint".into(), fault.hint.clone().into());
    }
    Value::Object(value)
}

fn faults(all: &[Fault]) -> Value {
    all.iter().map(fault).collect()
}

fn failure(stop: &Stop) -> (Value, u8) {
    let one = |code: &str, hint: String| json!({"ok": 0, "err": [{"code": code, "hint": hint}]});
    match stop {
        Stop::Usage(hint) | Stop::Core(Failure::Usage(hint)) => (one("usage", hint.clone()), 2),
        Stop::Core(Failure::Refused(all)) => (json!({"ok": 0, "err": faults(all)}), 1),
        Stop::Core(Failure::Conflict(files)) => {
            let hint = "正本が外で変わった。texed rebase でやり直すか、reset で捨てる";
            let error = json!({"code": "conflict", "files": files, "hint": hint});
            (json!({"ok": 0, "err": [error]}), 3)
        }
        Stop::Core(Failure::Busy) => {
            (one("busy", "ほかの texed が使っている。少し待ってからやり直す".into()), 3)
        }
        Stop::Core(Failure::Build(fault)) => {
            (json!({"ok": 0, "err": faults(std::slice::from_ref(fault))}), 4)
        }
        Stop::Core(Failure::Io(error)) => (one("io", error.to_string()), 5),
    }
}

/// 一度に受け取る操作の上限。
const LIMIT: u64 = 16 * 1024 * 1024;

fn input(args: &Args) -> Result<String> {
    let mut bytes = Vec::new();
    let read = match &args.file {
        Some(path) => {
            std::fs::File::open(path).and_then(|file| file.take(LIMIT).read_to_end(&mut bytes))
        }
        None => io::stdin().take(LIMIT).read_to_end(&mut bytes),
    };
    read.map_err(Failure::from)?;
    String::from_utf8(bytes).map_or_else(|_| usage("操作は UTF-8 で渡す"), Ok)
}

fn run(args: &Args) -> Result<Answer> {
    if args.command == "help" {
        return help(args);
    }
    let folder = args.project()?;
    if args.command == "reset" {
        args.alone()?;
        Session::reset(&folder)?;
        return Ok(Answer::json(&json!({"ok": 1})));
    }
    let paths = Paths::from_env();
    let library = Library::new(paths.template_folders());
    let machine = Machine::load(&paths);
    // 使い方の誤りは、文書を開く前に知らせる。
    let count = match (args.command.as_str(), args.names.as_slice()) {
        ("map", names) => {
            let known = |name: &String| name == "ref" || Kind::parse(name).is_some();
            if let Some(name) = names.iter().find(|name| !known(name)) {
                return usage(format!(
                    "種類 {name} はない（h p fig tab code eq flow list bib x ref）"
                ));
            }
            0
        }
        ("show", []) if args.find.is_none() => return usage("show の後に ID を並べる"),
        ("undo", [count]) => match count.parse() {
            Ok(count) if count > 0 => count,
            _ => return usage("undo の回数は 1 以上の数"),
        },
        ("undo", []) => 1,
        ("show", _) => 0,
        _ => {
            args.alone()?;
            0
        }
    };
    let text = if args.command == "do" { input(args)? } else { String::new() };
    let mut session = Session::open(&folder, &library)?;
    let answer = match args.command.as_str() {
        "map" => view::map(&session, args)?,
        "show" => view::show(&session, args)?,
        "do" => {
            let done = session.run(&text)?;
            let ids = |ids: &Vec<String>| match ids.as_slice() {
                [] => Value::Null,
                [one] => one.clone().into(),
                many => many.into(),
            };
            let new: Vec<Value> = done.new.iter().map(ids).collect();
            let mut value = json!({"ok": 1, "rev": done.rev, "new": new});
            if !done.packages.is_empty() {
                value["pkg"] = done.packages.into();
            }
            if !done.warnings.is_empty() {
                value["w"] = faults(&done.warnings);
            }
            if args.has("--commit") {
                // 反映できなくても、編集は `temp` に残っている。
                let (part, result, code) =
                    match commit(session, &folder, &library, &machine, args.has("--build")) {
                        Ok(Reflected::Done { files, pages, .. }) => {
                            if let Some(pages) = pages {
                                value["pages"] = pages.into();
                            }
                            ("files", files.into(), 0)
                        }
                        Ok(Reflected::Unbuilt(built)) => ("build", built, 4),
                        Err(stop) => {
                            let (error, code) = failure(&stop);
                            ("commit", error, code)
                        }
                    };
                value[part] = result;
                return Ok(Answer { text: value.to_string(), code });
            }
            if args.has("--build") {
                let (built, code) = match build(session, &machine) {
                    Ok(built) => (view::built(&built.0, &built.1), if built.1.ok { 0 } else { 4 }),
                    Err(stop) => failure(&stop),
                };
                // 組めなくても、編集は `temp` に残っている。
                value["build"] = built;
                return Ok(Answer { text: value.to_string(), code });
            }
            Answer::json(&value)
        }
        "build" => {
            if args.has("--main") {
                session.desk = Desk::open(&folder, &library).map_err(Failure::from)?;
            }
            let (desk, built) = build(session, &machine)?;
            let mut value = view::built(&desk, &built);
            if args.has("--log") {
                value["log"] = built.log.to_string_lossy().into();
            }
            return Ok(Answer { text: value.to_string(), code: if built.ok { 0 } else { 4 } });
        }
        "check" => {
            session.measure();
            let mut found = session.desk.check();
            found.extend(session.desk.measured.iter().cloned());
            let elements = session.elements();
            let (mut errors, mut warnings) = (Vec::new(), Vec::new());
            let fixes = operations::fixes(&session.desk, &found);
            for (number, problem) in found.iter().enumerate() {
                let mut value = view::problem(&session.desk, &elements, problem, args.has("-v"));
                let own: serde_json::Map<String, Value> = fixes
                    .iter()
                    .filter(|(of, ..)| *of == number)
                    .map(|(_, id, fix)| (id.clone(), fix.label.clone().into()))
                    .collect();
                if !own.is_empty() {
                    value["fix"] = own.into();
                }
                if gate::stops(problem) { errors.push(value) } else { warnings.push(value) }
            }
            let mut value = json!({"ok": 1, "rev": elements.rev, "err": errors});
            if !warnings.is_empty() {
                value["w"] = warnings.into();
            }
            Answer::json(&value)
        }
        "status" => {
            let status = session.status(&library)?;
            let mut value = json!({"ok": 1, "rev": status.rev, "steps": status.steps});
            if status.steps > 0 {
                value["changed"] = status.changed.into();
                value["removed"] = status.removed.into();
            }
            if !status.conflicts.is_empty() {
                value["conflict"] = status.conflicts.into();
            }
            Answer::json(&value)
        }
        "diff" => view::diff(&session, args)?,
        "undo" => {
            let undone = session.undo(count)?;
            let rev = session.elements().rev;
            Answer::json(&json!({"ok": 1, "rev": rev, "undone": undone}))
        }
        "rebase" => {
            let steps = session.rebase(&library)?;
            let rev = session.elements().rev;
            Answer::json(&json!({"ok": 1, "rev": rev, "steps": steps}))
        }
        _ => match commit(session, &folder, &library, &machine, args.has("--build"))? {
            Reflected::Done { session, files, pages } => {
                let rev = session.elements().rev;
                let mut value = json!({"ok": 1, "rev": rev, "files": files});
                if let Some(pages) = pages {
                    value["pages"] = pages.into();
                }
                Answer::json(&value)
            }
            Reflected::Unbuilt(built) => return Ok(Answer { text: built.to_string(), code: 4 }),
        },
    };
    Ok(answer)
}

enum Reflected {
    Done {
        session: Box<Session>,
        files: Vec<String>,
        pages: Option<usize>,
    },
    /// 組めなかったので、反映していない。中身はビルドの結果。
    Unbuilt(Value),
}

/// 正本に反映する。`build` か文書の設定があれば、組めたときだけ。
fn commit(
    mut session: Session,
    folder: &Path,
    library: &Library,
    machine: &Machine,
    with_build: bool,
) -> Result<Reflected> {
    let mut pages = None;
    if with_build || session.desk.project.settings.commit_build {
        session.verify(library)?;
        let draft = session.draft();
        let (desk, built) = build(session, machine)?;
        if !built.ok {
            return Ok(Reflected::Unbuilt(view::built(&desk, &built)));
        }
        pages = built.pages;
        session = Session::open(folder, library)?;
        // 組んでいる間は、ほかの `texed` を待たせていない。
        if session.draft() != draft {
            let fault = Fault::new("stale", "組んでいる間に temp が変わった。やり直す");
            return Err(Failure::Refused(vec![fault]).into());
        }
    }
    let files = session.commit(library)?;
    Ok(Reflected::Done { session: Box::new(session), files, pages })
}

/// `temp` のロックを放してから組む。
fn build(session: Session, machine: &Machine) -> Result<(Desk, Built)> {
    let job = session.compile(machine).map_err(Failure::Build)?;
    let desk = session.desk;
    Ok((desk, job.run()?))
}

const GUIDE: &str = "\
texed：TeX の文書を、行番号でなく ID で編集する。編集は temp にたまり、commit で正本に反映する
  map [種類…] [--in ID]  要素の一覧。種類は h p fig tab code eq flow list bib x ref
  show ID…               中身。見出しなら節の全部（--tex で表もソースのまま）
  map・show --find 文字  その文字を含む要素だけ。ID を知らないときに使う
  do [-f ファイル]       標準入力の JSON（操作1つか並び）を、まとめて検査して temp に書く
     --build で組む。--commit で正本への反映まで行う
  check [-v]             いまの問題と、直し方の ID
  status / diff          temp で変わった要素／変わった行
  undo [回数] / reset    do を戻す／temp を捨てる
  rebase                 正本が外で変わったとき、temp の操作をやり直す
  commit [--build]       正本に反映する（--build：組めたときだけ）
  build [--main] [--log] temp（--main：正本）を組む。結果はエラー、はみ出し、ページ数
  -C フォルダ            文書の場所。省くと、今のフォルダから上へ探す
場所：\"at\":\"after:ID\"・\"before:ID\"・\"in:見出しのID\"（節の終わり）・\"start\"・\"end\"
共通：\"as\":\"x\" を付けると、後の操作で @x、本文で \\ref{@x} と書ける。\"if\":\"ハッシュ\" で中身を確かめる
      同じ中身がほかにもある要素（map で ! の付くもの）には \"rev\" が要る
終了コード：0 成功 1 検査で停止（何も書かない） 2 使い方 3 食い違い・使用中 4 ビルド 5 読み書き
操作（texed help 操作 で項目）：";

fn help(args: &Args) -> Result<Answer> {
    if let [name] = args.names.as_slice() {
        let known = operations::HELP.iter().find(|(known, _)| known == name);
        let Some((name, text)) = known else { return usage(format!("操作 {name} はない")) };
        return Ok(Answer::text(format!("{name}：{text}")));
    }
    args.alone()?;
    let mut text = GUIDE.to_owned();
    for (name, about) in operations::HELP {
        text += &format!("\n  {name:<6}{}", about.lines().next().unwrap_or_default());
    }
    Ok(Answer::text(text))
}

fn main() -> ExitCode {
    let answer = Args::read(std::env::args().skip(1)).and_then(|args| run(&args));
    let (text, code) = match answer {
        Ok(answer) => (answer.text, answer.code),
        Err(stop) => {
            let (value, code) = failure(&stop);
            (value.to_string(), code)
        }
    };
    let mut out = io::stdout().lock();
    // 読む側が先に閉じても、結果は変わらない。
    let _ = out.write_all(text.as_bytes()).and_then(|()| out.write_all(b"\n"));
    ExitCode::from(code)
}
