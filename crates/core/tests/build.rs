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

/// pLaTeX は画像の大きさを自分で読めない。外部の実行を許さなくても、画像が入る。
#[test]
fn pictures_work_without_shell_escape() {
    let tools = Toolchain::detect(None);
    if ["platex", "dvipdfmx", "extractbb"].iter().any(|name| tools.get(name).is_none()) {
        return println!("platex がないため飛ばす");
    }
    let folder = Folder::new("pictures");
    let figures = folder.0.join("figures");
    fs::create_dir_all(&figures).unwrap();
    let sample =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../app/tests/fixture/figures/other.png");
    for name in ["a.png", "写真 1.png"] {
        fs::copy(&sample, figures.join(name)).unwrap();
    }
    let text = "\\documentclass{jarticle}\n\\usepackage[dvipdfmx]{graphicx}\n\\begin{document}\n\
        \\includegraphics{figures/a}\n\\includegraphics[width=3cm]{figures/写真 1.png}\n\
        \\end{document}\n";
    fs::write(folder.0.join("main.tex"), text).unwrap();
    let run = |quick| {
        let recipe = Recipe::new("platex");
        assert!(!recipe.shell_escape);
        let (folder, root) = (folder.0.clone(), "main.tex".into());
        let job = Job { folder, root, recipe, tools: tools.clone(), quick };
        engine::run(&job, &Arc::default()).unwrap()
    };
    let engines =
        |outcome: &Outcome| outcome.steps.iter().filter(|step| step.program == "platex").count();
    let first = run(true);
    assert!(first.success(), "{}", first.log);
    assert_eq!(engines(&first), 2);
    let again = run(true);
    assert!(again.success(), "{}", again.log);
    assert_eq!(engines(&again), 1, "調べた大きさを使い回していない");
    let size = folder.0.join(".texeditor/build/figures/a.xbb");
    let old = fs::read_to_string(&size).unwrap();
    assert!(old.contains("0 0 320 180"), "{old}");
    let left: Vec<_> = fs::read_dir(&figures).unwrap().collect();
    assert_eq!(left.len(), 2, "文書のフォルダに書いた");

    // 同じ名前の画像に替えると、大きさも替わる。
    let mut bytes = fs::read(&sample).unwrap();
    // IHDR の幅と CRC。
    bytes[16..20].copy_from_slice(&160u32.to_be_bytes());
    let mut check = flate2::Crc::new();
    check.update(&bytes[12..29]);
    bytes[29..33].copy_from_slice(&check.sum().to_be_bytes());
    fs::write(figures.join("a.png"), bytes).unwrap();
    run(true);
    let new = fs::read_to_string(&size).unwrap();
    assert!(new.contains("0 0 160 180"), "{new}");

    // 拡張子だけが違う画像があっても、書いたほうの大きさになる。
    fs::rename(figures.join("a.png"), figures.join("a.bmp")).unwrap();
    fs::copy(&sample, figures.join("a.png")).unwrap();
    let exact = text.replace("figures/a}", "figures/a.png}");
    fs::write(folder.0.join("main.tex"), &exact).unwrap();
    assert!(run(true).success());
    assert!(fs::read_to_string(&size).unwrap().contains("0 0 320 180"));
    fs::remove_file(figures.join("a.bmp")).unwrap();

    // 下のフォルダの TeX から、上の画像を読む。
    fs::create_dir_all(folder.0.join("tex")).unwrap();
    fs::write(folder.0.join("tex/up.tex"), text.replace("{figures/", "{../figures/")).unwrap();
    let recipe = Recipe::new("platex");
    let (place, root) = (folder.0.clone(), "tex/up.tex".into());
    let job = Job { folder: place, root, recipe, tools: tools.clone(), quick: true };
    for runs in [2, 1] {
        let up = engine::run(&job, &Arc::default()).unwrap();
        assert!(up.success(), "{}", up.log);
        assert_eq!(engines(&up), runs);
    }

    // 読めない画像は、これまでどおりエラーになる。
    fs::write(figures.join("a.png"), "x").unwrap();
    assert!(!run(false).success());
}
