//! 分けた表とコードを実際に組み、複数のページになることと、番号が変わらないことを確かめる。

use std::fs;
use std::sync::Arc;

use te_core::document::Document;
use te_core::engine::{self, Job, Recipe, Toolchain};
use te_core::index::{Index, Syntax};
use te_core::pages::{self, LongTable, Paging, Repeat};

/// ページ数と、最後に置いたラベルの番号。
fn build(name: &str, packages: &[&str], body: &str) -> Option<(usize, String)> {
    let tools = Toolchain::detect(None);
    if tools.get("pdflatex").is_none() {
        println!("pdflatex がないため飛ばす");
        return None;
    }
    let folder = std::env::temp_dir().join(format!("te-pages-{name}-{}", std::process::id()));
    fs::create_dir_all(&folder).unwrap();
    let packages: String = packages.iter().map(|p| format!("\\usepackage{{{p}}}\n")).collect();
    let text = format!(
        "\\documentclass{{article}}\n\\usepackage{{listings}}\n{packages}\\begin{{document}}\n{body}\n\
         \\begin{{table}}\\caption{{z}}\\label{{next}}\\end{{table}}\n\
         \\begin{{figure}}\\caption{{z}}\\label{{image}}\\end{{figure}}\n\\end{{document}}\n"
    );
    fs::write(folder.join("main.tex"), text).unwrap();
    let code: String = (1..=130).map(|line| format!("line {line}\n")).collect();
    fs::write(folder.join("a.txt"), code).unwrap();
    let recipe = Recipe { max_runs: 4, ..Recipe::new("pdflatex") };
    let job = Job { folder: folder.clone(), root: "main.tex".into(), recipe, tools, quick: false };
    let outcome = engine::run(&job, &Arc::default()).unwrap();
    assert!(outcome.success(), "{name}: {}", outcome.log);
    assert!(!outcome.log.contains("multiply"), "{}", outcome.log);
    let count = outcome.log.split("Output written on ").nth(1).unwrap();
    let count = count.split_once('(').unwrap().1.split(' ').next().unwrap().parse().unwrap();
    let find = |folder: &std::path::Path| {
        let mut stack = vec![folder.to_owned()];
        while let Some(folder) = stack.pop() {
            for entry in fs::read_dir(folder).unwrap().flatten() {
                if entry.path().is_dir() {
                    stack.push(entry.path());
                } else if entry.file_name() == "main.aux" {
                    return fs::read_to_string(entry.path()).unwrap();
                }
            }
        }
        panic!("main.aux がない")
    };
    let labels = find(&folder);
    let labels = labels.lines().filter(|line| line.starts_with("\\newlabel"));
    let mut labels: Vec<_> = labels
        .map(|line| {
            let (name, rest) = line["\\newlabel{".len()..].split_once("}{{").unwrap();
            format!("{name}={}", rest.split('}').next().unwrap())
        })
        .collect();
    labels.sort();
    let _ = fs::remove_dir_all(&folder);
    Some((count, labels.join(" ")))
}

fn index(text: &str) -> Index {
    Index::build(&Document::from_text(text), &Syntax::default())
}

#[test]
fn a_long_table_spans_pages_and_keeps_its_number() {
    let rows: String = (1..=120).map(|row| format!("    {row} & x \\\\\n")).collect();
    for (name, caption, rule) in
        [("above", true, true), ("below", false, false), ("none", true, true)]
    {
        let title = if name == "none" { "" } else { "  \\caption{t}\\label{t}\n" };
        let (first, second) = if caption { (title, "") } else { ("", title) };
        let text = format!(
            "\\begin{{table}}[htbp]\n  \\centering\n{first}  \\begin{{tabular}}{{|l|r|}}\n    \\hline\n    n & v \\\\ \\hline\n{rows}    \\hline\n  \\end{{tabular}}\n{second}\\end{{table}}\n"
        );
        let index = index(&text);
        let number = index.environments.iter().position(|e| e.name == "tabular").unwrap();
        let repeat = if name == "above" { Repeat::Continued } else { Repeat::None };
        let options = LongTable { heads: 1, repeat, rule };
        // pdfLaTeX で組めるように、題だけ英字にする。
        let made =
            pages::long_table(&text, &index, &Syntax::default(), number, options, "\n").unwrap();
        let body = made.edit.text.replace("（続き）", " cont.");
        let Some((count, labels)) = build(name, &made.packages, &body) else { return };
        assert!(count >= 3, "{name}: {count} ページ");
        let expected = if name == "none" { "image=1 next=1" } else { "image=1 next=2 t=1" };
        assert_eq!(labels, expected, "{name}");
    }
}

#[test]
fn long_code_spans_pages_and_keeps_its_number() {
    let code = "\\lstinputlisting[frame=single,numbers=left]{a.txt}";
    let float = format!(
        "\\begin{{figure}}[htbp]\n  \\centering\n  {code}\n  \\caption{{f}}\\label{{f}}\n\\end{{figure}}"
    );
    let ranges = Paging::Ranges(vec![1..=40, 41..=80, 81..=130]);
    let cases = [
        ("closed", code, Paging::Continue { closed: true }, 3, "image=1 next=1"),
        ("float", &float, Paging::Continue { closed: false }, 3, "f=1 image=2 next=1"),
        ("both", &float, Paging::Continue { closed: true }, 3, "f=1 image=2 next=1"),
        ("split", &float, ranges, 3, "f=1 image=2 next=1"),
    ];
    for (name, text, paging, least, expected) in cases {
        let index = index(text);
        let listing = pages::listings(text, &index).remove(0);
        let made = pages::paginate(text, &index, &Syntax::default(), &listing, 130, &paging, "\n")
            .unwrap();
        let body = made.edit.text.replace("（続き）", " cont.");
        let Some((count, labels)) = build(name, &made.packages, &body) else { return };
        assert!(count >= least, "{name}: {count} ページ");
        assert_eq!(labels, expected, "{name}");
    }
}
