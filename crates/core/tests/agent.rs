//! エージェントの編集の試験。`te-core` を直接呼び、`temp`・検査・反映を確かめる。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use te_core::gate::Fault;
use te_core::operations::Done;
use te_core::project::{digest, hex};
use te_core::session::{Failure, Session};
use te_core::template::Library;

/// 正本の文字コードが外で変わっても、`temp` を失わず、やり直せる。
#[test]
fn a_new_encoding_outside_can_be_rebased() {
    let text = wrap("最初の段落の文章です。\n\n次の段落です。\n");
    let old = te_core::encoding::Encoding::ShiftJis.encode(&text).unwrap();
    let doc = Doc::new(&[("main.tex", &old)]);
    let id = doc.id("最初");
    doc.run(&format!(r#"{{"op":"sub","id":"{id}","from":"最初","to":"はじめ"}}"#)).unwrap();
    fs::write(doc.0.join("main.tex"), &text).unwrap();
    assert!(doc.text().contains("はじめの段落"));
    assert!(!doc.open().diff().unwrap().is_empty());
    let mut session = doc.open();
    assert!(matches!(session.commit(&library()), Err(Failure::Conflict(_))));
    session.rebase(&library()).unwrap();
    session.commit(&library()).unwrap();
    assert_eq!(doc.disk(), text.replace("最初", "はじめ").as_bytes());
}

/// 反映の記録が壊れていても、`reset` で使えるようになる。
#[test]
fn reset_works_with_a_broken_journal() {
    let doc = Doc::body("a\n");
    drop(doc.open());
    let before = doc.disk();
    fs::write(doc.0.join(".texeditor/temp/commit.toml"), "[[[").unwrap();
    assert!(matches!(Session::open(&doc.0, &library()), Err(Failure::Io(_))));
    Session::reset(&doc.0).unwrap();
    doc.open();
    assert_eq!(doc.disk(), before);
}

static NEXT: AtomicU32 = AtomicU32::new(0);

struct Doc(PathBuf);

impl Drop for Doc {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn library() -> Library {
    Library::new(vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("../../templates")])
}

impl Doc {
    fn empty() -> Self {
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("texeditor-agent-{}-{number}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        Self(folder)
    }

    fn new(files: &[(&str, &[u8])]) -> Self {
        let doc = Self::empty();
        for (path, bytes) in files {
            let path = doc.0.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        }
        doc
    }

    fn body(body: &str) -> Self {
        Self::new(&[("main.tex", wrap(body).as_bytes())])
    }

    fn open(&self) -> Session {
        Session::open(&self.0, &library()).unwrap()
    }

    fn run(&self, ops: &str) -> Result<Done, Vec<Fault>> {
        match self.open().run(ops) {
            Ok(done) => Ok(done),
            Err(Failure::Refused(faults)) => Err(faults),
            Err(other) => panic!("{other:?}"),
        }
    }

    /// 通らない操作の、理由の名前。
    fn refused(&self, ops: &str) -> Vec<String> {
        self.run(ops).expect_err(ops).into_iter().map(|fault| fault.code).collect()
    }

    /// `temp` での本文。
    fn text(&self) -> String {
        self.open().desk.project.document("main.tex").unwrap().text().to_owned()
    }

    fn inner(&self) -> String {
        let text = self.text();
        let start = text.find("\\begin{document}\n").unwrap() + 17;
        text[start..text.find("\\end{document}").unwrap()].to_owned()
    }

    fn disk(&self) -> Vec<u8> {
        fs::read(self.0.join("main.tex")).unwrap()
    }

    fn id(&self, start: &str) -> String {
        let session = self.open();
        let elements = session.elements();
        let project = &session.desk.project;
        let mut found = elements
            .list
            .iter()
            .filter(|e| te_core::elements::source(project, e).starts_with(start));
        found.next().unwrap_or_else(|| panic!("{start} がない")).id.clone()
    }

    /// `temp` の、ロックを除いた全ファイル。
    fn temp(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        fn walk(folder: &Path, all: &mut BTreeMap<PathBuf, Vec<u8>>) {
            for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, all);
                } else if path.file_name().is_some_and(|name| name != "lock") {
                    all.insert(path.clone(), fs::read(&path).unwrap());
                }
            }
        }
        let mut all = BTreeMap::new();
        walk(&self.0.join(".texeditor/temp"), &mut all);
        all
    }
}

fn wrap(body: &str) -> String {
    format!("\\documentclass{{ltjsarticle}}\n\\begin{{document}}\n{body}\\end{{document}}\n")
}

const BODY: &str = "\\section{一}\\label{sec:a}\n最初の段落。\n\n次の段落。\n\\subsection{内}\n内側。\n\\section{二}\\label{sec:b}\n節\\ref{sec:a}を見る。\n";

#[test]
fn edits_stay_in_the_draft_until_they_are_committed() {
    let doc = Doc::body(BODY);
    let before = doc.disk();
    let done = doc
        .run(
            r#"[{"op":"head","at":"after:sec:a","title":"間","label":"sec:m","as":"m"},
            {"op":"text","at":"in:@m","text":"\\ref{@m}の本文。"},
            {"op":"text","at":"after:sec:m","text":"先頭。"}]"#,
        )
        .unwrap();
    assert_eq!(done.new[0], ["sec:m"]);
    assert_eq!(doc.disk(), before);
    let expected = BODY.replace(
        "内側。\n",
        "内側。\n\n\\section{間}\\label{sec:m}\n先頭。\n\n\\ref{sec:m}の本文。\n\n",
    );
    assert_eq!(doc.inner(), expected);
    let mut session = doc.open();
    assert_eq!(session.commit(&library()).unwrap(), ["main.tex"]);
    drop(session);
    assert_eq!(doc.disk(), wrap(&expected).as_bytes());
    // 画面の履歴からも戻せる。
    let session = doc.open();
    assert!(session.is_empty());
    let history = session.desk.project.history();
    assert_eq!(history.entry.len(), 1);
    let mut project = te_core::project::Project::open(&doc.0).unwrap();
    project.restore(&history.entry[0]).unwrap();
    project.save("main.tex", false).unwrap();
    assert_eq!(doc.disk(), before);
}

#[test]
fn undo_goes_back_one_call_at_a_time() {
    let doc = Doc::body(BODY);
    let first = doc.text();
    doc.run(r#"{"op":"sub","id":"sec:a","from":"一","to":"壱"}"#).unwrap();
    let second = doc.text();
    doc.run(r#"{"op":"text","at":"in:sec:b","text":"終わり"}"#).unwrap();
    assert_eq!(doc.open().undo(1).unwrap(), 1);
    assert_eq!(doc.text(), second);
    assert_eq!(doc.open().undo(9).unwrap(), 1);
    assert_eq!(doc.text(), first);
    assert!(doc.temp().is_empty());
}

#[test]
fn an_old_id_stops_and_tells_the_new_one() {
    let doc = Doc::body(BODY);
    let old = doc.id("最初の段落");
    let op = |text: &str| format!(r#"{{"op":"text","id":"{old}","text":"{text}"}}"#);
    let new = doc.run(&op("直した段落。")).unwrap().new[0][0].clone();
    assert_ne!(old, new);
    let faults = doc.run(&op("もう一度。")).unwrap_err();
    assert_eq!(faults[0].code, "stale");
    assert!(faults[0].hint.contains(&new), "{faults:?}");
    // 正本が外で変わっても、古い ID は通らない。
    let doc = Doc::body(BODY);
    fs::write(doc.0.join("main.tex"), wrap(&BODY.replace("最初の", "外で変えた"))).unwrap();
    assert_eq!(doc.refused(&op("上書き")), ["stale"]);
    assert_eq!(
        doc.refused(r#"{"op":"sub","id":"sec:a","from":"一","to":"二","if":"zzzzz"}"#),
        ["stale"]
    );
}

#[test]
fn one_call_can_point_at_the_same_ids_throughout() {
    let doc = Doc::body(BODY);
    let id = doc.id("最初の段落");
    let ops = format!(
        r#"[{{"op":"sub","id":"{id}","from":"最初","to":"初め"}},
            {{"op":"sub","id":"{id}","from":"段落","to":"文"}},
            {{"op":"text","at":"after:{id}","text":"追加。"}},
            {{"op":"move","id":"{id}","at":"in:sec:b"}},
            {{"op":"sub","id":"{id}","from":"文","to":"文章"}}]"#
    );
    doc.run(&ops).unwrap();
    let expected = "\\section{一}\\label{sec:a}\n追加。\n\n次の段落。\n\\subsection{内}\n内側。\n\\section{二}\\label{sec:b}\n節\\ref{sec:a}を見る。\n\n初めの文章。\n";
    assert_eq!(doc.inner(), expected);
}

#[test]
fn equal_paragraphs_are_told_apart() {
    let same = "同じ。\n\n同じ。\n\n同じ。\n\n同じ。\n";
    let doc = Doc::body(&format!("\\section{{一}}\n{same}"));
    let session = doc.open();
    let elements = session.elements();
    let ids: Vec<String> = elements.list.iter().map(|element| element.id.clone()).collect();
    let mut unique = ids.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), ids.len());
    let vague = elements.list.iter().position(|element| !element.unique).unwrap();
    let rev = elements.rev.clone();
    drop(session);
    let op = |more: &str| format!(r#"{{"op":"text","id":"{}","text":"違う。"{more}}}"#, ids[vague]);
    assert_eq!(doc.refused(&op("")), ["ambiguous"]);
    assert_eq!(doc.refused(&op(r#","rev":"zzzzzz""#)), ["stale"]);
    doc.run(&op(&format!(r#","rev":"{rev}""#))).unwrap();
    let text = doc.inner();
    let lines: Vec<&str> = text.lines().filter(|line| line.ends_with('。')).collect();
    assert_eq!(lines[vague - 1], "違う。");
    assert_eq!(lines.iter().filter(|line| **line == "同じ。").count(), 3);
}

#[test]
fn every_failure_is_reported_and_nothing_is_written() {
    let doc = Doc::body(BODY);
    doc.run(r#"{"op":"text","at":"in:sec:b","text":"前の編集"}"#).unwrap();
    let before = doc.temp();
    let faults = doc
        .run(
            r#"[{"op":"text","at":"in:sec:b","text":"良い"},
            {"op":"text","id":"pnone0","text":"a","as":"x"},
            {"op":"text","at":"after:@x","text":"頼るもの"},
            {"op":"nothing"},
            {"op":"text","at":"in:sec:b"},
            {"op":"text","at":"in:sec:b","text":"a","colour":1},
            {"op":"del","id":"sec:a"}]"#,
        )
        .unwrap_err();
    let found: Vec<(usize, &str)> = faults.iter().map(|f| (f.i.unwrap(), &*f.code)).collect();
    assert_eq!(found, [(1, "stale"), (3, "op"), (4, "field"), (5, "field"), (6, "referred")]);
    assert_eq!(doc.temp(), before);
    // 通った後の検査で止まったときも同じ。
    let faults = doc.run(r#"{"op":"text","at":"in:sec:b","text":"\\ref{nowhere}"}"#).unwrap_err();
    assert_eq!((faults[0].i, &*faults[0].code), (Some(0), "reference"));
    assert_eq!(doc.temp(), before);
    assert!(matches!(doc.open().run("{"), Err(Failure::Usage(_))));
}

#[test]
fn tex_that_changes_the_document_is_refused() {
    let doc = Doc::body(BODY);
    for text in [
        "\\begin{figure}x\\end{figure}",
        "\\section{x}",
        "\\input{x}",
        "\\catcode`\\%=12",
        "\\write18{dir}",
        "\\directlua{x}",
        "\\newcommand{\\x}{y}",
        "\\def\\x{y}",
        "\\usepackage{x}",
        "\\label{x}",
        "\\bibitem{x} y",
        "$$x$$",
        "\\[x\\]",
        "^^5cinput x",
        "{開いたまま",
        "$x",
        "\\end{document}",
        "\\csname input\\endcsname",
        "\\makeatletter",
        "\\textbf{\\input{x}}",
        "\\begin{verbatim}x\\end{verbatim}",
        "\\ifx a b\\fi",
    ] {
        let op = serde_json::json!({"op": "text", "at": "in:sec:b", "text": text});
        doc.run(&op.to_string()).expect_err(text);
        let op = serde_json::json!({"op": "head", "at": "in:sec:b", "title": text});
        doc.run(&op.to_string()).expect_err(text);
        let op = serde_json::json!({"op": "list", "at": "in:sec:b", "items": [text]});
        doc.run(&op.to_string()).expect_err(text);
        let op = serde_json::json!({"op": "sub", "id": "sec:b", "from": "二", "to": text});
        doc.run(&op.to_string()).expect_err(text);
    }
    assert!(doc.temp().is_empty());
}

#[test]
fn special_characters_are_escaped_outside_formulas() {
    let doc = Doc::body(BODY);
    let text = r"50% と a_b & #1、\% は $x_1 & y$、\url{http://a/b_c%20d#e} と \textbf{a_b}";
    let op = serde_json::json!({"op": "text", "at": "in:sec:b", "text": text});
    doc.run(&op.to_string()).unwrap();
    let expected =
        r"50\% と a\_b \& \#1、\% は $x_1 & y$、\url{http://a/b_c%20d#e} と \textbf{a\_b}";
    assert!(doc.text().contains(expected), "{}", doc.text());
}

#[test]
fn headings_keep_their_contents_and_references() {
    let doc = Doc::body(BODY);
    let ops = r#"[{"op":"head","id":"sec:a","title":"新","level":2,"label":"sec:z"}]"#;
    doc.run(ops).unwrap();
    let text = doc.inner();
    assert!(text.starts_with("\\subsection{新}\\label{sec:z}\n"), "{text}");
    assert!(text.contains("\\subsubsection{内}") && text.contains("節\\ref{sec:z}"), "{text}");
    doc.open().undo(1).unwrap();
    doc.run(r#"{"op":"move","id":"sec:b","at":"before:sec:a"}"#).unwrap();
    let text = doc.inner();
    assert!(text.starts_with("\\section{二}\\label{sec:b}\n節\\ref{sec:a}を見る。\n"), "{text}");
    assert!(text.trim_end().ends_with("\\subsection{内}\n内側。"), "{text}");
    assert_eq!(doc.refused(r#"{"op":"move","id":"sec:a","at":"in:sec:a"}"#), ["place"]);
    doc.open().undo(1).unwrap();
    // 参照しているものごと消すなら、止めない。
    doc.run(r#"[{"op":"del","id":"sec:b"},{"op":"del","id":"sec:a"}]"#).unwrap();
    assert_eq!(doc.inner(), "");
}

#[test]
fn an_empty_document_can_be_filled() {
    let doc = Doc::body("");
    doc.run(
        r#"[{"op":"head","at":"end","title":"一","as":"a"},{"op":"text","at":"in:@a","text":"本文"},
            {"op":"head","at":"end","title":"二"},{"op":"text","at":"start","text":"はじめ"}]"#,
    )
    .unwrap();
    assert_eq!(doc.inner(), "はじめ\n\n\\section{一}\n本文\n\n\\section{二}\n");
}

#[test]
fn comments_and_names_are_left_alone() {
    let doc = Doc::body("\\section{一}\n本文 % 大事な注釈\n続き \\url{http://a}。\n");
    let id = doc.id("本文");
    let text = format!(r#"{{"op":"text","id":"{id}","text":"新しい"}}"#);
    assert_eq!(doc.refused(&text), ["comment"]);
    let twice = format!(r#"{{"op":"sub","id":"{id}","from":"文","to":""}}"#);
    doc.run(&twice).unwrap();
    assert!(doc.text().contains("本 % 大事な注釈"));
}

#[test]
fn a_changed_original_is_a_conflict_until_rebased() {
    let doc = Doc::body(BODY);
    let id = doc.id("最初の段落");
    doc.run(&format!(r#"{{"op":"sub","id":"{id}","from":"最初","to":"初め"}}"#)).unwrap();
    doc.run(r#"{"op":"text","at":"in:sec:b","text":"足した。"}"#).unwrap();
    let outside = wrap(&BODY.replace("内側。", "外で直した。"));
    fs::write(doc.0.join("main.tex"), &outside).unwrap();
    let before = doc.temp();
    assert!(matches!(doc.open().commit(&library()), Err(Failure::Conflict(_))));
    let op = r#"{"op":"text","at":"in:sec:b","text":"x"}"#;
    assert!(matches!(doc.open().run(op), Err(Failure::Conflict(_))));
    assert_eq!(doc.temp(), before);
    assert_eq!(doc.disk(), outside.as_bytes());
    assert_eq!(doc.open().rebase(&library()).unwrap(), 2);
    doc.open().commit(&library()).unwrap();
    let text = String::from_utf8(doc.disk()).unwrap();
    assert!(text.contains("初めの段落") && text.contains("外で直した") && text.contains("足した"));

    // 対象が外で変わっていれば、やり直さず、何も変えない。
    let doc = Doc::body(BODY);
    doc.run(&format!(r#"{{"op":"sub","id":"{id}","from":"最初","to":"初め"}}"#)).unwrap();
    fs::write(doc.0.join("main.tex"), wrap(&BODY.replace("最初の", "外の"))).unwrap();
    let before = doc.temp();
    assert!(matches!(doc.open().rebase(&library()), Err(Failure::Refused(_))));
    assert_eq!(doc.temp(), before);
}

/// 2つのファイルに分けた文書。
fn split() -> Doc {
    let main = wrap("\\section{一}\\label{sec:a}\n本文。\n\\input{sub}\n");
    let sub = "\\section{二}\\label{sec:b}\n節\\ref{sec:a}。\n";
    Doc::new(&[("main.tex", main.as_bytes()), ("sub.tex", sub.as_bytes())])
}

#[test]
fn an_interrupted_commit_is_taken_back() {
    let doc = split();
    let old = (doc.disk(), fs::read(doc.0.join("sub.tex")).unwrap());
    doc.run(r#"{"op":"head","id":"sec:a","label":"sec:c"}"#).unwrap();
    // 1つ目だけを書いたところで止まった形を作る。
    let session = doc.open();
    let new = session.desk.project.document("main.tex").unwrap().to_bytes().unwrap();
    let after = session.desk.project.document("sub.tex").unwrap().to_bytes().unwrap();
    drop(session);
    let name = |bytes: &[u8]| hex(&digest(bytes));
    let journal = format!(
        "[[file]]\npath = \"main.tex\"\nbefore = \"{}\"\nafter = \"{}\"\n[[file]]\npath = \"sub.tex\"\nbefore = \"{}\"\nafter = \"{}\"\n",
        name(&old.0),
        name(&new),
        name(&old.1),
        name(&after),
    );
    fs::write(doc.0.join(".texeditor/temp/commit.toml"), journal).unwrap();
    fs::write(doc.0.join("main.tex"), &new).unwrap();
    let mut session = doc.open();
    assert_eq!(doc.disk(), old.0);
    assert!(!doc.0.join(".texeditor/temp/commit.toml").exists());
    // `temp` は残っているので、そのまま反映できる。
    assert_eq!(session.commit(&library()).unwrap(), ["main.tex", "sub.tex"]);
    assert_eq!((doc.disk(), fs::read(doc.0.join("sub.tex")).unwrap()), (new, after));
}

#[cfg(windows)]
#[test]
fn a_failed_commit_puts_every_file_back() {
    use std::os::windows::fs::OpenOptionsExt;
    let doc = split();
    let old = doc.disk();
    doc.run(r#"{"op":"head","id":"sec:a","label":"sec:c"}"#).unwrap();
    let before = doc.temp();
    let mut session = doc.open();
    // 2つ目を、置き換えられないように開いておく。読むことはできる。
    let held = fs::OpenOptions::new().read(true).share_mode(1).open(doc.0.join("sub.tex")).unwrap();
    assert!(matches!(session.commit(&library()), Err(Failure::Io(_))));
    drop((held, session));
    assert_eq!(doc.disk(), old);
    assert_eq!(doc.temp(), before);
    doc.open().commit(&library()).unwrap();
}

#[test]
fn a_half_written_draft_does_not_matter() {
    let doc = Doc::body(BODY);
    doc.run(r#"{"op":"text","at":"in:sec:b","text":"一つ目"}"#).unwrap();
    let text = doc.text();
    // オブジェクトを書いた後、記録を置き換える前に止まった形。
    let folder = doc.0.join(".texeditor/temp");
    fs::write(folder.join("objects").join("0".repeat(64)), "途中").unwrap();
    assert_eq!(doc.text(), text);
    // 記録が壊れていたら、書かずに止める。捨てることはできる。
    fs::write(folder.join("state.toml"), "[[step]\n").unwrap();
    assert!(matches!(Session::open(&doc.0, &library()), Err(Failure::Io(_))));
    Session::reset(&doc.0).unwrap();
    assert_eq!(doc.text(), wrap(BODY));
}

#[test]
fn calls_at_the_same_time_wait_for_each_other() {
    let doc = Doc::body(BODY);
    std::thread::scope(|scope| {
        for number in 0..8 {
            let doc = &doc;
            scope.spawn(move || {
                let op = format!(r#"{{"op":"text","at":"in:sec:b","text":"並行{number}。"}}"#);
                doc.run(&op).unwrap();
            });
        }
    });
    let text = doc.text();
    assert!((0..8).all(|number| text.contains(&format!("並行{number}。"))));
    assert_eq!(doc.open().steps(), 8);
}

#[test]
fn a_record_cannot_reach_outside_the_document() {
    let doc = Doc::body(BODY);
    let outside = Doc::new(&[("victim.txt", b"keep")]);
    let folder = doc.0.join(".texeditor/temp");
    doc.run(r#"{"op":"text","at":"in:sec:b","text":"x"}"#).unwrap();
    let (keep, bad) = (hex(&digest(b"keep")), hex(&digest(b"bad")));
    fs::write(folder.join("objects").join(&bad), "bad").unwrap();
    let name = outside.0.file_name().unwrap().to_str().unwrap();
    let journal = format!(
        "[[file]]\npath = \"../{name}/victim.txt\"\nbefore = \"{bad}\"\nafter = \"{keep}\"\n"
    );
    fs::write(folder.join("commit.toml"), journal).unwrap();
    assert!(matches!(Session::open(&doc.0, &library()), Err(Failure::Io(_))));
    assert_eq!(fs::read(outside.0.join("victim.txt")).unwrap(), b"keep");
}

/// 文字コードと改行を保つ。
#[test]
fn shift_jis_and_crlf_survive() {
    let text = wrap(BODY).replace("ltjsarticle", "jarticle").replace('\n', "\r\n");
    let bytes = te_core::encoding::Encoding::ShiftJis.encode(&text).unwrap();
    let doc = Doc::new(&[("main.tex", &bytes)]);
    let mut session = doc.open();
    if session.desk.project.document("main.tex").is_none() {
        panic!("Shift_JIS の文書を開けない");
    }
    session.run(r#"{"op":"text","at":"in:sec:b","text":"足した\n二行目"}"#).unwrap();
    session.commit(&library()).unwrap();
    let expected = text.replace("見る。\r\n", "見る。\r\n\r\n足した\r\n二行目\r\n");
    assert_eq!(doc.disk(), te_core::encoding::Encoding::ShiftJis.encode(&expected).unwrap());
    let faults = session.run(r#"{"op":"text","at":"in:sec:b","text":"😀"}"#);
    assert!(matches!(faults, Err(Failure::Refused(faults)) if faults[0].code == "encoding"));
}

/// 1×1 の PNG。
const PNG: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 2, 0,
    0, 0, 144, 119, 83, 222, 0, 0, 0, 12, 73, 68, 65, 84, 8, 215, 99, 248, 207, 192, 0, 0, 3, 1, 1,
    0, 24, 221, 141, 176, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];

fn rich() -> Doc {
    let doc = Doc::body(BODY);
    fs::write(doc.0.join("a.png"), PNG).unwrap();
    fs::write(doc.0.join("b.png"), PNG).unwrap();
    fs::write(doc.0.join("main.c"), "int a;\nint b;\nint c;\nint d;\n").unwrap();
    doc
}

#[test]
fn figures_are_placed_and_adjusted() {
    let doc = rich();
    let done = doc
        .run(r#"[{"op":"fig","at":"after:sec:b","file":"a.png","caption":"装置,概要","label":"fig:a","width":60,"as":"f"},
            {"op":"text","at":"in:sec:b","text":"図\\ref{@f}に示す。"}]"#)
        .unwrap();
    assert_eq!(done.new[0], ["fig:a"]);
    assert_eq!(done.packages, ["graphicx"]);
    let text = doc.text();
    assert!(text.contains("\\includegraphics[width=0.6\\linewidth]{a.png}"), "{text}");
    assert!(text.contains("図\\ref{fig:a}に示す。"), "{text}");
    doc.run(r#"{"op":"fig","id":"fig:a","width":"5cm","file":"b.png","caption":"新しい題","label":"fig:b","space":[4,-2],"place":"fixed"}"#).unwrap();
    let text = doc.text();
    for part in [
        "\\begin{figure}[H]",
        "\\includegraphics[width=5cm]{b.png}",
        "\\caption{新しい題}\\label{fig:b}",
        "\\ref{fig:b}に",
        "\\setlength{\\abovecaptionskip}{4pt}",
        "\\usepackage{float}",
    ] {
        assert!(text.contains(part), "{part}\n{text}");
    }
    let fig = |more: &str| format!(r#"{{"op":"fig","at":"in:sec:b","caption":"x",{more}}}"#);
    for (more, code) in [
        (r#""file":"none.png""#, "missing"),
        (r#""file":"../a.png""#, "outside"),
        (r#""file":"C:/a.png""#, "outside"),
        (r#""file":"/a.png""#, "outside"),
        (r#""file":"main.c""#, "kind"),
        (r#""file":"a.png","width":0"#, "field"),
        (r#""file":"a.png","width":"1cm\\input""#, "field"),
        (r#""file":"a.png","label":"fig:b""#, "label"),
        (r#""file":"a.png","label":"}x""#, "label"),
    ] {
        assert_eq!(doc.refused(&fig(more)), [code], "{more}");
    }
}

#[test]
fn tables_change_by_cell_row_and_column() {
    let doc = rich();
    doc.run(r#"{"op":"table","at":"in:sec:b","rows":[["名前","値"],["a_1",1],["b",2.5]],"caption":"表","label":"tab:a","align":"lr"}"#).unwrap();
    let grid = || {
        let text = doc.text();
        let start = text.find("\\begin{tabular}").unwrap();
        text[start..text.find("\\end{tabular}").unwrap()].to_owned()
    };
    assert_eq!(
        grid(),
        "\\begin{tabular}{|l|r|}\n    \\hline\n    名前 & 値 \\\\\n    \\hline\n    a\\_1 & 1 \\\\\n    \\hline\n    b & 2.5 \\\\\n    \\hline\n  "
    );
    doc.run(r#"{"op":"table","id":"tab:a","set":{"B2":"10 & 20%","A3":"β"},"add_rows":[["c",3],["d",4]],"after_row":2,"del_rows":[1]}"#).unwrap();
    assert_eq!(
        grid(),
        "\\begin{tabular}{|l|r|}\n    \\hline\n    a\\_1 & 10 \\& 20\\% \\\\\n    \\hline\n    c & 3 \\\\\n    \\hline\n    d & 4 \\\\\n    \\hline\n    β & 2.5 \\\\\n    \\hline\n  "
    );
    doc.run(r#"{"op":"table","id":"tab:a","add_cols":[["1","2","3","4"]],"after_col":"0","del_cols":["B"],"align":"lc"}"#).unwrap();
    let text = grid();
    assert!(text.starts_with("\\begin{tabular}{|"), "{text}");
    assert!(text.contains("1 & a\\_1 \\\\") && text.contains("4 & β \\\\"), "{text}");
    let before = doc.temp();
    for (more, code) in [
        (r#""set":{"Z9":"x"}"#, "table"),
        (r#""set":{"9":"x"}"#, "field"),
        (r#""add_rows":[["1"]]"#, "field"),
        (r#""del_rows":[9]"#, "field"),
        (r#""del_cols":["Q"]"#, "field"),
        (r#""set":{"A1":"\\\\ \\hline"}"#, "table"),
    ] {
        let op = format!(r#"{{"op":"table","id":"tab:a",{more}}}"#);
        assert_eq!(doc.refused(&op), [code], "{more}");
    }
    assert_eq!(doc.temp(), before);
}

#[test]
fn code_is_listed_from_its_file() {
    let doc = rich();
    doc.run(r#"[{"op":"code","at":"in:sec:b","file":"main.c","lines":"1-2","caption":"処理","label":"fig:c"},
        {"op":"code","at":"in:sec:b","file":"main.c"}]"#)
        .unwrap();
    let text = doc.text();
    assert!(
        text.contains("\\lstinputlisting[language=C,firstline=1,lastline=2,firstnumber=1]{main.c}"),
        "{text}"
    );
    assert!(text.contains("\\usepackage{listings}"));
    doc.run(
        r#"{"op":"code","id":"fig:c","lines":"2-3","look":"color","numbers":false,"caption":"新"}"#,
    )
    .unwrap();
    let text = doc.text();
    assert!(text.contains("firstline=2,lastline=3,firstnumber=2,style="), "{text}");
    assert!(text.contains("\\lstdefinestyle") && text.contains("\\caption{新}"), "{text}");
    let op = |lines: &str| format!(r#"{{"op":"code","id":"fig:c","lines":"{lines}"}}"#);
    assert_eq!(doc.refused(&op("3-9")), ["field"]);
    assert_eq!(doc.refused(&op("0")), ["field"]);
}

#[test]
fn works_urls_and_citations() {
    let doc = rich();
    doc.run(r#"[{"op":"bib","key":"smith","text":"スミス,「A_B」","as":"s"},
        {"op":"bib","kind":"web","key":"web","author":"組織","title":"頁","url":"https://a.jp/x_y%20z","visited":"2026年1月1日"},
        {"op":"cite","id":"sec:b","keys":["@s","web"],"after":"二"},
        {"op":"text","at":"in:sec:b","text":"これを見る。","as":"p"},
        {"op":"url","id":"@p","url":"https://b.jp/a_b#c","after":"これ"},
        {"op":"cite","id":"@p","keys":["smith"]}]"#)
        .unwrap();
    let text = doc.text();
    assert!(text.contains("これ\\url{https://b.jp/a_b#c}を見る\\cite{smith}。"), "{text}");
    assert!(text.contains("\\bibitem{smith} スミス,「A\\_B」"), "{text}");
    assert!(text.contains("\\url{https://a.jp/x_y%20z}"), "{text}");
    doc.run(r#"{"op":"bib","id":"smith","key":"smith20","text":"新しい"}"#).unwrap();
    let text = doc.text();
    assert!(text.contains("\\cite{smith20,web}") && text.contains("\\cite{smith20}。"), "{text}");
    assert_eq!(doc.refused(r#"{"op":"del","id":"smith20"}"#), ["referred"]);
    assert_eq!(doc.refused(r#"{"op":"bib","id":"smith20","key":"web"}"#), ["label"]);
    assert_eq!(
        doc.refused(r#"{"op":"cite","id":"sec:b","keys":["no"],"after":"二"}"#),
        ["citation"]
    );
    assert_eq!(
        doc.refused(r#"{"op":"url","id":"sec:b","url":"javascript:x","after":"二"}"#),
        ["field"]
    );
}

#[test]
fn formulas_change_shape_and_label() {
    let doc = rich();
    doc.run(
        r#"[{"op":"math","at":"in:sec:b","tex":"E = mc^2","label":"eq:e"},
        {"op":"text","at":"in:sec:b","text":"式\\ref{eq:e}。"},
        {"op":"math","at":"in:sec:b","tex":"a &= b \\\\\n c &= d"}]"#,
    )
    .unwrap();
    let text = doc.inner();
    assert!(
        text.contains("見る。\n\\begin{equation}\\label{eq:e}\n  E = mc^2\n\\end{equation}\n"),
        "{text}"
    );
    assert!(text.contains("\\begin{align}\n  a &= b \\\\\n c &= d\n\\end{align}"), "{text}");
    doc.run(r#"{"op":"math","id":"eq:e","tex":"E = \\frac{1}{2} m v^2","label":"eq:f"}"#).unwrap();
    let text = doc.inner();
    assert!(text.contains("\\label{eq:f}") && text.contains("式\\ref{eq:f}。"), "{text}");
    doc.run(r#"{"op":"math","id":"eq:f","shape":"aligned"}"#).unwrap();
    assert!(doc.inner().contains("\\begin{align}\n"), "{}", doc.inner());
    for tex in ["$x$", "x^^M", "\\input{a}", "{x", "a % b", "\\end{equation}", "x\n\ny", "\\]", ""]
    {
        let op = serde_json::json!({"op": "math", "at": "in:sec:b", "tex": tex});
        doc.run(&op.to_string()).expect_err(tex);
    }
    assert_eq!(doc.refused(r#"{"op":"math","id":"eq:f","shape":"display"}"#), ["label"]);
}

#[test]
fn flowcharts_go_in_and_come_back() {
    let doc = rich();
    let steps = r#"[{"shape":"terminal","text":"開始"},{"id":"q","shape":"decision","text":"$x$ > 0?","no":"e"},
        {"text":"処理","next":"q"},{"id":"e","shape":"terminal","text":"終了"}]"#;
    doc.run(&format!(
        r#"{{"op":"flow","at":"in:sec:b","caption":"流れ","label":"fig:f","steps":{steps}}}"#
    ))
    .unwrap();
    let source = |doc: &Doc| {
        let session = doc.open();
        let elements = session.elements();
        let project = &session.desk.project;
        let found = elements.list.iter().find(|element| element.id == "fig:f").unwrap();
        te_core::elements::source(project, found).to_owned()
    };
    let read = te_core::operations::steps_of(&source(&doc)).unwrap();
    assert_eq!(read.as_array().unwrap().len(), 4);
    assert_eq!(read[1]["no"], "s4");
    assert_eq!(read[2]["next"], "s2");
    // 読んだ形を渡し直すと、同じ図になる。
    let before = doc.text();
    let again = serde_json::json!({"op": "flow", "id": "fig:f", "steps": read});
    doc.run(&again.to_string()).unwrap();
    assert_eq!(doc.text(), before);
    doc.run(r#"{"op":"flow","id":"fig:f","caption":"新","steps":[{"shape":"terminal","text":"始"},{"shape":"terminal","text":"終"}]}"#).unwrap();
    assert!(source(&doc).contains("\\caption{新}"));
    let bad = r#"{"op":"flow","at":"in:sec:b","caption":"x","steps":[{"shape":"decision","text":"?"},{"text":"a"}]}"#;
    assert_eq!(doc.refused(bad), ["flow"]);
    let bad = r#"{"op":"flow","at":"in:sec:b","caption":"x","steps":[{"text":"a","next":"zz"}]}"#;
    assert_eq!(doc.refused(bad), ["field"]);
}

#[test]
fn a_found_problem_can_be_fixed_by_its_id() {
    let doc = Doc::body(
        "\\section{一}\\label{sec:a}\n本文\\ref{sec:b}。\n\\begin{align*}x\\end{align*}\n",
    );
    let session = doc.open();
    let found = session.desk.check();
    let all = te_core::operations::fixes(&session.desk, &found);
    let (_, id, _) = all.first().expect("直し方が1つもない").clone();
    drop(session);
    let op = format!(r#"{{"op":"fix","id":"{id}"}}"#);
    doc.run(&op).unwrap();
    assert_eq!(doc.refused(&op), ["stale"]);
}

/// 同梱の3系統で、どの操作も、対象の外を1行も変えない。
#[test]
fn every_operation_leaves_the_rest_of_real_documents_alone() {
    let library = library();
    let mut tried = 0;
    for name in ["jikken2", "jikken2-overleaf", "jikken3"] {
        let package = library.list().into_iter().find(|p| p.manifest.id == name).unwrap();
        if !package.has_original() {
            eprintln!("原本がないため飛ばした：{name}");
            continue;
        }
        let doc = Doc::empty();
        let folder = doc.0.join("doc");
        package.create_document(&folder).unwrap();
        fs::write(folder.join("agent.png"), PNG).unwrap();
        fs::write(folder.join("agent.c"), "int a;\nint b;\n").unwrap();
        let doc = Doc(folder);
        let session = doc.open();
        let elements = session.elements();
        assert!(!elements.list.is_empty(), "{name}");
        let project = &session.desk.project;
        let heading = elements.list.iter().find(|e| e.level.is_some()).unwrap().id.clone();
        let plain = |element: &&te_core::elements::Element| {
            let text = te_core::elements::source(project, element);
            element.kind == te_core::elements::Kind::Paragraph
                && element.unique
                && !text.contains(['%', '\\'])
        };
        let paragraph = elements.list.iter().find(plain).map(|element| element.id.clone());
        let rev = elements.rev.clone();
        drop(session);
        let at = |op: &str| {
            format!(
                r#"[{{{op},"at":"in:{heading}","rev":"{rev}","as":"x"}},{{"op":"text","at":"before:@x","text":"図表\\ref{{@x}}を見る"}}]"#
            )
        };
        let mut inserts = vec![
            format!(r#"{{"op":"text","at":"in:{heading}","rev":"{rev}","text":"足す, 文."}}"#),
            format!(r#"{{"op":"list","at":"in:{heading}","rev":"{rev}","items":["あ","い"]}}"#),
            format!(r#"{{"op":"math","at":"in:{heading}","rev":"{rev}","tex":"x = 1"}}"#),
            at(r#""op":"fig","file":"agent.png","caption":"図の題""#),
            at(r#""op":"table","rows":[["a","b"]],"caption":"表の題""#),
            at(r#""op":"code","file":"agent.c","caption":"コード""#),
            at(
                r#""op":"flow","caption":"流れ","steps":[{"shape":"terminal","text":"始"},{"shape":"terminal","text":"終"}]"#,
            ),
        ];
        inserts.push(
            r#"[{"op":"bib","key":"agent","text":"文献"},{"op":"text","at":"end","text":"引用"}]"#
                .into(),
        );
        let folder = &doc.0;
        let read = || -> BTreeMap<PathBuf, Vec<u8>> {
            let files = fs::read_dir(folder).unwrap().flatten().map(|entry| entry.path());
            files.filter(|p| p.is_file()).map(|p| (p.clone(), fs::read(p).unwrap())).collect()
        };
        let original = read();
        // 消えた行の数。1バイトを1文字にして、文字コードによらず比べる。
        let kept = |old: &[u8], new: &[u8], except: usize| {
            let text = |bytes: &[u8]| bytes.iter().map(|b| char::from(*b)).collect::<String>();
            let hunks = te_core::document::hunks(&text(old), &text(new));
            let removed = te_core::document::Side::Removed;
            let lost =
                hunks.iter().flat_map(|hunk| &hunk.lines).filter(|(side, _)| *side == removed);
            let lost: Vec<&str> = lost.map(|(_, line)| line.as_str()).collect();
            assert!(lost.len() <= except, "{name}: {lost:?}");
        };
        let restore = || {
            for (path, bytes) in &original {
                fs::write(path, bytes).unwrap();
            }
            let _ = fs::remove_dir_all(folder.join(".texeditor/temp"));
        };
        let mut run = |ops: &str, except: usize| {
            let mut session = doc.open();
            match session.run(ops) {
                Ok(_) => {}
                Err(Failure::Refused(faults)) => panic!("{name}: {ops}\n{faults:?}"),
                Err(other) => panic!("{name}: {other:?}"),
            }
            session.commit(&library).unwrap();
            drop(session);
            let now = read();
            assert_eq!(now.len(), original.len());
            assert_ne!(now, original, "{ops}");
            for (path, old) in &original {
                kept(old, &now[path], except);
            }
            restore();
            tried += 1;
        };
        for ops in &inserts {
            run(ops, 0);
        }
        if let Some(id) = paragraph {
            let session = doc.open();
            let elements = session.elements();
            let element = &elements.list[elements.find(&session.desk.project, &id).unwrap()];
            let text = te_core::elements::source(&session.desk.project, element).to_owned();
            drop(session);
            let count = text.lines().count();
            run(&format!(r#"{{"op":"text","id":"{id}","text":"置き換え"}}"#), count);
            run(
                &format!(r#"{{"op":"cite","id":"{id}","keys":["zz"]}}"#)
                    .replace("\"op\":\"cite\"", "\"op\":\"url\",\"url\":\"https://a.jp\"")
                    .replace(",\"keys\":[\"zz\"]", ""),
                count,
            );
        }
    }
    eprintln!("{tried} 回の操作を確かめた");
}
