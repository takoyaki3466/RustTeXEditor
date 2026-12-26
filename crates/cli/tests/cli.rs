//! 実際の `texed.exe` を動かし、終了コードと、1行の JSON を確かめる。

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};

use serde_json::{Value, json};
use te_core::engine::Toolchain;
use te_core::place::permission_key;
use te_core::template::Library;

static NEXT: AtomicU32 = AtomicU32::new(0);

struct Place(PathBuf);

impl Drop for Place {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const MAIN: &str = "\\documentclass{ltjsarticle}\n\\begin{document}\n\\section{One}\\label{sec:a}\nFirst paragraph.\n\n\\begin{table}[htbp]\n  \\caption{T}\\label{tab:t}\n  \\begin{tabular}{lr}\n    a & b \\\\\n  \\end{tabular}\n\\end{table}\nSee \\ref{tab:t}.\n\\end{document}\n";

impl Place {
    fn new() -> Self {
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let folder = std::env::temp_dir().join(format!("texed-{}-{number}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(folder.join("doc")).unwrap();
        Self(folder)
    }

    fn with_main() -> Self {
        let place = Self::new();
        fs::write(place.doc().join("main.tex"), MAIN).unwrap();
        place
    }

    fn doc(&self) -> PathBuf {
        self.0.join("doc")
    }

    fn texed(&self, args: &[&str], input: &str) -> (i32, String) {
        let mut child = Command::new(env!("CARGO_BIN_EXE_texed"))
            .args(args)
            .current_dir(self.doc())
            .env("TEXEDITOR_DATA", self.0.join("data"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // 使い方の誤りでは、読まずに終わる。
        let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
        let out = child.wait_with_output().unwrap();
        assert!(out.stderr.is_empty(), "{}", String::from_utf8_lossy(&out.stderr));
        (out.status.code().unwrap(), String::from_utf8(out.stdout).unwrap())
    }

    /// 決めた終了コードで、1行の JSON を返すこと。
    fn json(&self, args: &[&str], input: &str, code: i32) -> Value {
        let (found, text) = self.texed(args, input);
        assert_eq!(found, code, "{args:?} {text}");
        assert_eq!(text.lines().count(), 1, "{args:?} {text}");
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["ok"], u8::from(code == 0), "{args:?} {text}");
        value
    }
}

#[test]
fn every_command_answers() {
    let place = Place::with_main();
    let (code, map) = place.texed(&["map"], "");
    assert_eq!(code, 0);
    assert!(map.contains("\nh1 sec:a One (p2)\ntab tab:t T"), "{map}");
    let map = place.json(&["map", "p", "ref", "--json"], "", 0);
    assert_eq!(map["ref"]["tab:t"].as_array().unwrap().len(), 1);
    let id = map["list"][0]["id"].as_str().unwrap().to_owned();
    let (_, shown) = place.texed(&["show", &id, "tab:t"], "");
    assert!(shown.starts_with(&format!("{id}\nFirst paragraph.\ntab:t #")), "{shown}");
    assert!(shown.ends_with("A-B lr\n1|a|b\n"), "{shown}");
    let rev = place.json(&["status"], "", 0)["rev"].clone();

    let op = json!({"op": "sub", "id": id, "from": "First", "to": "1st"}).to_string();
    let done = place.json(&["do"], &op, 0);
    assert_ne!(done["rev"], rev);
    assert_eq!(place.json(&["status"], "", 0)["changed"], done["new"]);
    let (_, diff) = place.texed(&["diff"], "");
    assert_eq!(diff, "main.tex\n-First paragraph.\n+1st paragraph.\n");
    assert_eq!(place.json(&["undo"], "", 0)["rev"], rev);
    fs::write(place.0.join("ops.json"), &op).unwrap();
    place.json(&["do", "-f", "../ops.json"], "", 0);
    place.json(&["reset"], "", 0);
    assert_eq!(place.json(&["status"], "", 0)["steps"], 0);
    place.json(&["check"], "", 0);
    place.json(&["check", "-v"], "", 0);

    place.json(&["do"], &op, 0);
    let main = place.doc().join("main.tex");
    fs::write(&main, MAIN.replace("One", "Two")).unwrap();
    assert_eq!(place.json(&["commit"], "", 3)["err"][0]["code"], "conflict");
    place.json(&["rebase"], "", 0);
    assert_eq!(place.json(&["commit"], "", 0)["files"], json!(["main.tex"]));
    assert_eq!(
        fs::read_to_string(main).unwrap(),
        MAIN.replace("One", "Two").replace("First", "1st")
    );
}

#[test]
fn finds_and_commits_in_one_call_each() {
    let place = Place::with_main();
    let main = place.doc().join("main.tex");
    let (code, found) = place.texed(&["map", "--find", "First"], "");
    assert_eq!((code, found.lines().count()), (0, 2), "{found}");
    let id = found.lines().last().unwrap().split(' ').nth(1).unwrap().to_owned();
    let list = place.json(&["map", "tab", "--find", "a & b", "--json"], "", 0);
    assert_eq!(list["list"][0]["id"], "tab:t");
    let (_, shown) = place.texed(&["show", "--find", "a & b"], "");
    assert!(shown.starts_with("tab:t #"), "{shown}");
    assert_eq!(place.json(&["map", "--find", "nothing"], "", 1)["err"][0]["code"], "none");

    let op = json!({"op": "sub", "id": id, "from": "First", "to": "1st"}).to_string();
    let done = place.json(&["do", "--commit"], &op, 0);
    assert_eq!(done["files"], json!(["main.tex"]));
    assert_eq!(fs::read_to_string(&main).unwrap(), MAIN.replace("First", "1st"));
    let status = place.json(&["status"], "", 0);
    assert_eq!((&status["steps"], &status["rev"]), (&json!(0), &done["rev"]));
    // 検査で止まれば、正本も `temp` も変わらない。
    place.json(&["do", "--commit"], r#"{"op":"del","id":"tab:t"}"#, 1);
    assert_eq!(fs::read_to_string(&main).unwrap(), MAIN.replace("First", "1st"));
    // 何も変わらないなら、履歴も残さない。
    let history = || fs::read(place.doc().join(".texeditor/history/index.toml")).unwrap();
    let before = history();
    assert_eq!(place.json(&["commit"], "", 0)["files"], json!([]));
    assert_eq!(history(), before);
}

#[test]
fn failures_have_their_own_codes() {
    let place = Place::with_main();
    let refused = place.json(&["do"], r#"{"op":"del","id":"tab:t"}"#, 1);
    assert_eq!(refused["err"][0]["code"], "referred");
    assert_eq!(refused["err"][0]["i"], 0);
    place.json(&["show", "nothing"], "", 1);
    for args in [
        &["what"][..],
        &["map", "zzz"],
        &["map", "--tex"],
        &["show"],
        &["undo", "0"],
        &["commit", "x"],
        &["help", "what"],
        &["map", "-C"],
        &["status", "-f", "x"],
        &["status", "--find", "x"],
        &["map", "--find", ""],
    ] {
        place.json(args, "", 2);
    }
    place.json(&["do"], "[]", 2);
    place.json(&["do"], "not json", 2);
    place.json(&["do", "-f", "none.json"], "", 5);
    // ほかの `texed` が使っている間は待ち、空かなければ止める。
    let lock = place.doc().join(".texeditor/temp/lock");
    let held = fs::File::options().write(true).open(lock).unwrap();
    held.lock().unwrap();
    assert_eq!(place.json(&["map"], "", 3)["err"][0]["code"], "busy");
    drop(held);
    // 文書のないフォルダ。
    let empty = Place::new();
    empty.json(&["map"], "", 2);
    let folder = place.doc();
    assert_eq!(empty.texed(&["-C", folder.to_str().unwrap(), "map"], "").0, 0);
}

#[test]
fn help_is_short() {
    let place = Place::new();
    let (code, help) = place.texed(&["help"], "");
    assert_eq!(code, 0);
    assert!(help.lines().count() <= 40, "{}", help.lines().count());
    for (name, _) in te_core::operations::HELP {
        let (code, text) = place.texed(&["help", name], "");
        assert!(code == 0 && text.lines().count() <= 9, "{text}");
    }
}

fn has_tex() -> bool {
    let found = !Toolchain::detect(None).is_empty();
    if !found {
        eprintln!("TeX がないため飛ばした");
    }
    found
}

#[test]
fn builds_decide_whether_to_commit() {
    if !has_tex() {
        return;
    }
    let place = Place::with_main();
    let good = r#"{"op":"text","at":"in:sec:a","text":"Good."}"#;
    let done = place.json(&["do", "--build"], good, 0);
    assert_eq!(done["build"]["pages"], 1, "{done}");
    // 定義のない命令は、検査では注意だけ。組めば失敗する。
    let bad = r#"{"op":"text","at":"in:sec:a","text":"\\nosuchcommand x"}"#;
    let (code, text) = place.texed(&["do", "--build"], bad);
    let done: Value = serde_json::from_str(&text).unwrap();
    assert_eq!((code, &done["ok"], &done["build"]["ok"]), (4, &json!(1), &json!(0)), "{text}");
    assert_eq!(done["w"][0]["code"], "unknown");
    let id = done["new"][0].as_str().unwrap();
    assert_eq!(done["build"]["err"][0]["id"], id, "{text}");
    let before = fs::read(place.doc().join("main.tex")).unwrap();
    place.json(&["commit", "--build"], "", 4);
    // 編集は残し、正本には反映しない。
    let (code, text) = place.texed(&["do", "--build", "--commit"], good);
    let done: Value = serde_json::from_str(&text).unwrap();
    assert_eq!((code, &done["ok"], &done["build"]["ok"]), (4, &json!(1), &json!(0)), "{text}");
    assert_eq!(fs::read(place.doc().join("main.tex")).unwrap(), before);
    place.json(&["undo"], "", 0);
    // 設定でも、同じ条件にできる。
    fs::write(place.doc().join(".texeditor/project.toml"), "commit_build = true\n").unwrap();
    place.json(&["commit"], "", 4);
    assert_eq!(fs::read(place.doc().join("main.tex")).unwrap(), before);
    place.json(&["undo"], "", 0);
    assert_eq!(place.json(&["commit"], "", 0)["pages"], 1);
    let built = place.json(&["build", "--main", "--log"], "", 0);
    assert!(Path::new(built["log"].as_str().unwrap()).is_file());
}

/// 同梱の3系統を、`temp` のまま組む。
#[test]
fn bundled_templates_build_from_the_draft() {
    if !has_tex() {
        return;
    }
    let library = Library::new(vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("../../templates")]);
    std::thread::scope(|scope| {
        for name in ["jikken2", "jikken2-overleaf", "jikken3"] {
            let package = library.list().into_iter().find(|p| p.manifest.id == name).unwrap();
            if !package.has_original() {
                eprintln!("原本がないため飛ばした：{name}");
                continue;
            }
            scope.spawn(move || {
                let place = Place::new();
                fs::remove_dir(place.doc()).unwrap();
                package.create_document(&place.doc()).unwrap();
                // 画面で許可した形。minted は外部のプログラムを使う。
                let folder = te_core::project::plain(&place.doc().canonicalize().unwrap());
                let key = permission_key(&folder, Some(&package));
                fs::create_dir_all(place.0.join("data")).unwrap();
                let settings = format!("programs = [{}]\n", json!(key));
                fs::write(place.0.join("data/settings.toml"), settings).unwrap();
                let done = place.json(
                    &["do", "--build"],
                    r#"{"op":"text","at":"end","text":"足した文．"}"#,
                    0,
                );
                assert_eq!(done["build"]["ok"], 1, "{name} {done}");
                assert!(done["build"]["pages"].as_u64().unwrap() >= 1, "{name} {done}");
            });
        }
    });
}
