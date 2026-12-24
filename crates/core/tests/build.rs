//! 実際に組んで確かめる。TeX がなければ飛ばす。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use te_core::engine::{self, Job, Outcome, Recipe, Toolchain};
use te_core::project::digest;
use te_core::{create, live, output, texlog};

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let folder = std::env::temp_dir().join(format!("te-build-{name}-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        Self(folder)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run(folder: &Path, tools: &Toolchain, quick: bool, runs: u32) -> Outcome {
    let recipe = Recipe { max_runs: runs, ..Recipe::new("pdflatex") };
    let (folder, root, tools) = (folder.to_owned(), "main.tex".into(), tools.clone());
    engine::run(&Job { folder, root, recipe, tools, quick }, &Arc::default()).unwrap()
}

const TEXT: &str = "\\documentclass{article}\n\\begin{document}\n\\tableofcontents\n\
    \\section{One}\\label{a}\nSee \\ref{a}.\n\\end{document}\n";

#[test]
fn the_copy_shows_unsaved_text_and_the_output_is_settled() {
    let tools = Toolchain::detect(None);
    if tools.get("pdflatex").is_none() {
        return println!("pdflatex がないため飛ばす");
    }
    let folder = Folder::new("live");
    let main = folder.0.join("main.tex");
    fs::write(&main, TEXT).unwrap();
    let before = digest(&fs::read(&main).unwrap());

    let unsaved = TEXT.replace("See", "Unsaved text, see");
    let texts = BTreeMap::from([("main.tex".to_owned(), unsaved.into_bytes())]);
    let copy = live::copy(&folder.0, "main.tex", &texts).unwrap();
    let first = run(&copy, &tools, true, 4);
    assert_eq!(first.steps.len(), 1);
    assert!(first.success() && first.unsettled, "{}", first.log);
    let mut last = first;
    for _ in 0..3 {
        if !last.unsettled {
            break;
        }
        last = run(&copy, &tools, true, 4);
    }
    assert!(!last.unsettled && last.success(), "参照が落ち着かない");
    assert_eq!(digest(&fs::read(&main).unwrap()), before, "元のファイルが変わった");
    assert!(!folder.0.join("main.pdf").exists());

    // 出力は、空の状態から参照が落ち着くまで組む。
    output::clear(&folder.0).unwrap();
    let outcome = run(&folder.0, &tools, false, 8);
    assert!(outcome.success() && !outcome.unsettled && outcome.steps.len() >= 2);
    assert!(!outcome.log.contains("undefined references"));
    let made = output::Made::read(outcome.pdf.as_deref().unwrap()).unwrap();
    output::clear(&folder.0).unwrap();
    let mut settings = output::Settings::default();
    let placed = made.place(&mut settings, &folder.0.join("提出"), "報告").unwrap();
    assert!(fs::read(placed).unwrap().starts_with(b"%PDF"));
    let left: Vec<_> = fs::read_dir(folder.0.join("提出")).unwrap().collect();
    assert_eq!(left.len(), 1, "途中のファイルが残った");
    assert!(!folder.0.join(".texeditor/build").exists());

    // 組めない文書では、PDF を返さない。
    fs::write(&main, TEXT.replace("\\section{One}", "\\undefinedcommand")).unwrap();
    assert!(!run(&folder.0, &tools, false, 8).success());
}

/// 空の文書は、書いた本文がそのまま PDF になる。
#[test]
fn a_blank_document_becomes_a_pdf() {
    let tools = Toolchain::detect(None);
    if tools.get("lualatex").is_none() {
        return println!("lualatex がないため飛ばす");
    }
    let folder = Folder::new("blank");
    let target = folder.0.join("新しい文書");
    let root = create::blank(&target).unwrap();
    let mut text = fs::read_to_string(&root).unwrap();
    assert_eq!(text, create::BLANK);
    let recipe = Recipe::new(engine::guess(&text).unwrap());
    let job = Job { folder: target, root: "main.tex".into(), recipe, tools, quick: false };
    let empty = engine::run(&job, &Arc::default()).unwrap();
    assert!(!empty.success() && texlog::is_empty(&empty.log), "{}", empty.log);
    text.insert_str(create::BLANK_START, "はじめての本文。");
    fs::write(&root, &text).unwrap();
    let outcome = engine::run(&job, &Arc::default()).unwrap();
    assert!(outcome.success(), "{}", outcome.log);
    assert!(fs::read(outcome.pdf.unwrap()).unwrap().starts_with(b"%PDF"));
}
