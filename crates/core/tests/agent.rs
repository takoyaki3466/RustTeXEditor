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
