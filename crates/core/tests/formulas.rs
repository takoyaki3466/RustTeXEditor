//! 数式の試験。記号と定型を実際の TeX で組み、手元の文書の数式を読んで書き戻す。

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use te_core::document::Document;
use te_core::encoding;
use te_core::engine::{Job, Recipe, Toolchain, run};
use te_core::formula::{Formula, Kind, Node, PARTS, READY, Shape, matrix, template};
use te_core::index::{Index, Syntax};
use te_core::lexer::Verbatim;
use te_core::symbols::SYMBOLS;
use te_core::texlog;

/// 空の枠を `x` で埋める。
fn fill(row: &mut [Node]) {
    for node in row {
        for slot in &mut node.slots {
            if slot.required && slot.is_blank() {
                slot.row.push(Node::leaf(Kind::Atom, "x"));
            }
            fill(&mut slot.row);
        }
    }
}

#[test]
fn every_symbol_and_pattern_typesets() {
    let tools = Toolchain::detect(None);
    if tools.is_empty() {
        eprintln!("TeX がないため飛ばした");
        return;
    }
    let mut sources: Vec<String> =
        SYMBOLS.iter().map(|symbol| format!("\\{}", symbol.command)).collect();
    sources.extend(READY.iter().chain(PARTS).map(|pattern| pattern.source.to_owned()));
    for name in ["matrix", "pmatrix", "bmatrix", "vmatrix"] {
        sources.push(matrix(name, 2, 3));
    }
    let mut body = String::new();
    let mut packages = BTreeSet::new();
    for source in &sources {
        let mut formula = Formula::blank(Shape::Display, "\n");
        formula.body = template(source);
        if matches!(formula.body[0].kind, Kind::Upper | Kind::Lower) {
            formula.body.insert(0, Node::leaf(Kind::Atom, "x"));
        }
        packages.extend(formula.packages());
        // 空の枠のままでも、埋めた後でも、どの形でも組める。
        body += &formula.sample();
        fill(&mut formula.body);
        for shape in [Shape::Inline, Shape::Numbered, Shape::Aligned, Shape::Display] {
            formula.set_shape(shape, "\n");
            body += &format!("\n\n{}\n\n", formula.write());
        }
    }
    let packages: String =
        packages.iter().map(|name| format!("\\usepackage{{{name}}}\n")).collect();
    let folder = std::env::temp_dir().join(format!("te-formulas-{}", std::process::id()));
    std::thread::scope(|scope| {
        for (engine, class) in [
            ("lualatex", "{ltjsarticle}"),
            ("platex", "[dvipdfmx]{jsarticle}"),
            ("uplatex", "[uplatex,dvipdfmx]{jsarticle}"),
        ] {
            let (folder, tools) = (folder.join(engine), tools.clone());
            let (packages, body) = (&packages, &body);
            scope.spawn(move || {
                std::fs::create_dir_all(&folder).unwrap();
                let text = format!(
                    "\\documentclass{class}\n{packages}\\begin{{document}}\n{body}\\end{{document}}\n"
                );
                std::fs::write(folder.join("main.tex"), text).unwrap();
                let recipe = Recipe::new(engine);
                let job = Job { folder, root: "main.tex".into(), recipe, tools, quick: true };
                let made = run(&job, &Arc::new(AtomicBool::new(false))).unwrap();
                let errors: Vec<_> = made.log.lines().filter(|l| l.starts_with('!')).collect();
                assert!(made.success() && errors.is_empty(), "{engine}: {errors:?}");
                assert!(!texlog::is_empty(&made.log), "{engine}");
            });
        }
    });
    let _ = std::fs::remove_dir_all(&folder);
}

fn sources(folder: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            sources(&path, found);
        } else if path.extension().is_some_and(|end| end == "tex") {
            found.push(path);
        }
    }
}

/// 配布物の数式は、読んで書き戻しても1バイトも変わらない。
#[test]
fn real_formulas_are_unchanged() {
    let mut files = Vec::new();
    sources(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../templates"), &mut files);
    let (mut count, mut raw) = (0, 0);
    for path in &files {
        let bytes = std::fs::read(path).unwrap();
        let encoding::Detected::Certain(encoding) = encoding::detect(&bytes) else { continue };
        let Some(text) = encoding.decode(&bytes) else { continue };
        let document = Document::new(text, encoding, Verbatim::default());
        let index = Index::build(&document, &Syntax::default());
        for math in &index.math {
            let name = math.environment.map(|at| index.environments[at].name.as_str());
            let formula = Formula::read(document.text(), math, name);
            assert_eq!(formula.write(), document.text()[math.span.clone()], "{path:?}");
            count += 1;
            raw += usize::from(formula.body.iter().any(|node| node.kind == Kind::Raw));
        }
    }
    println!("{} 個のファイル、数式 {count} 個、読めない部分のある式 {raw} 個", files.len());
    if count == 0 {
        eprintln!("原本がないため飛ばした");
    }
}
