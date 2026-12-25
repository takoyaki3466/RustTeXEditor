//! フローチャートの試験。実際の TeX で組み、はみ出しの直し方が効くかを確かめる。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use te_core::chart::{self, Drawn};
use te_core::diagnostics::{self, Diagnostic};
use te_core::engine::{Job, Recipe, Toolchain, run};
use te_core::fixes::Context;
use te_core::flow::{self, Flow, Next, Shape, Style};
use te_core::project::Project;
use te_core::rules::Profile;
use te_core::texlog;

const CLASSES: [(&str, &str); 3] =
    [("lualatex", "{ltjsarticle}"), ("platex", "{jsarticle}"), ("uplatex", "[uplatex]{jsarticle}")];

/// 分岐、戻り、合流があり、すべての形を使う。
fn sample() -> Flow {
    let mut flow = Flow::new();
    let rows = [
        (Shape::Data, "データを読む", 0),
        (Shape::Decision, "$x_1 > 0$ か & 残り<5%か", 0),
        (Shape::Routine, "平均を求める_#1", 1),
        (Shape::Process, "結果をファイルに書き出してから次の行へ進む", 0),
        (Shape::Decision, "終わりか", 0),
        (Shape::Process, "次へ", 1),
    ];
    flow.steps.remove(1);
    for (number, (shape, text, column)) in rows.into_iter().enumerate() {
        flow.insert(number + 1, shape);
        flow.steps[number + 1].text = text.into();
        flow.steps[number + 1].column = column;
    }
    let ids: Vec<usize> = flow.steps.iter().map(|step| step.id).collect();
    flow.steps[2].other = Next::To(ids[3]);
    flow.steps[5].other = Next::To(ids[6]);
    flow.steps[6].next = Next::To(ids[1]);
    assert!(flow.troubles().is_empty(), "{:?}", flow.troubles());
    flow
}

fn long(count: usize) -> Flow {
    let mut flow = Flow::new();
    for at in 1..=count {
        flow.insert(at, if at % 4 == 0 { Shape::Data } else { Shape::Process });
        flow.steps[at].text = format!("手順 {at}");
    }
    flow
}

struct Made {
    log: String,
    found: Vec<Diagnostic>,
    folder: PathBuf,
}

fn build(folder: &Path, engine: &str, text: &str, tools: &Toolchain) -> Made {
    std::fs::create_dir_all(folder).unwrap();
    std::fs::write(folder.join("main.tex"), text).unwrap();
    let job = Job {
        folder: folder.to_owned(),
        root: "main.tex".into(),
        recipe: Recipe::new(engine),
        tools: tools.clone(),
        quick: true,
    };
    let made = run(&job, &Arc::new(AtomicBool::new(false))).unwrap();
    let errors: Vec<_> = made.log.lines().filter(|line| line.starts_with('!')).collect();
    assert!(made.success() && errors.is_empty(), "{engine}: {errors:?}");
    let project = Project::open(&folder.join("main.tex")).unwrap();
    let area = chart::measured(&made.log);
    assert!(area.is_some());
    let found = diagnostics::from_log(&project, &texlog::parse(&made.log), 1, area);
    Made { log: made.log, found, folder: folder.to_owned() }
}

/// 図を1つ入れた文書。
fn document(folder: &Path, engine: &str, class: &str, flow: &Flow, style: Style) -> String {
    let empty = format!(
        "\\documentclass{class}\n\\begin{{document}}\n{}%\n図。\n\\end{{document}}\n",
        chart::MEASURE
    );
    std::fs::create_dir_all(folder).unwrap();
    std::fs::write(folder.join("main.tex"), &empty).unwrap();
    with(folder, engine, None, |context| {
        let drawn = Drawn { flows: std::slice::from_ref(flow), style };
        let figure = chart::create(context, &drawn, "処理の流れ", "htbp", "\n");
        let mut edits = BTreeMap::new();
        chart::load(context, &mut edits).unwrap();
        let document = context.project.document("main.tex").unwrap();
        let made = document.preview(&edits["main.tex"], 0..empty.len()).unwrap().text;
        made.replace("図。\n", &format!("図。\n{figure}"))
    })
}

fn with<T>(
    folder: &Path,
    engine: &str,
    area: Option<chart::Area>,
    run: impl FnOnce(&Context<'_>) -> T,
) -> T {
    let project = Project::open(&folder.join("main.tex")).unwrap();
    let facts = diagnostics::facts(&project, Some(engine));
    let profile = Profile::default();
    run(&Context { project: &project, profile: &profile, facts: &facts, original: &|_| None, area })
}

#[test]
fn flows_typeset_and_remedies_work() {
    let tools = Toolchain::detect(None);
    if tools.is_empty() {
        eprintln!("TeX がないため飛ばした");
        return;
    }
    let kept = std::env::var_os("TE_KEEP").map(PathBuf::from);
    let base = kept
        .clone()
        .unwrap_or_else(|| std::env::temp_dir().join(format!("te-flows-{}", std::process::id())));
    std::thread::scope(|scope| {
        for (engine, class) in CLASSES {
            let (base, tools) = (base.join(engine), &tools);
            scope.spawn(move || {
                let folder = base.join("sample");
                let text = document(&folder, engine, class, &sample(), Style::default());
                let made = build(&folder, engine, &text, tools);
                assert!(!made.found.iter().any(|d| d.rule == chart::RULE), "{:?}", made.found);
                assert!(!made.log.contains("Missing character"), "{engine}");

                let folder = base.join("tall");
                let text = document(&folder, engine, class, &long(13), Style::default());
                let made = build(&folder, engine, &text, tools);
                let found: Vec<_> = made.found.iter().filter(|d| d.rule == chart::RULE).collect();
                assert_eq!(found.len(), 1, "{engine}: {:?}", made.found);
                assert!(found[0].certain && found[0].file.is_some(), "{found:?}");
                println!("{engine}：{}", found[0].message);

                // 図の高さの見積もりは、実際と 3mm まで。
                let area = chart::measured(&made.log).unwrap();
                let (_, height) = flow::layout(&long(13), Style::default()).size();
                let guessed = height - chart::limit(area, "処理の流れ").height;
                let real = chart::over(&found[0].detail).unwrap();
                assert!((0. ..4.).contains(&(guessed - real)), "{engine}: {guessed} と {real}");

                let texts = with(&made.folder, engine, Some(area), |context| {
                    let fixes = context.fixes(found[0]);
                    let document = context.project.document("main.tex").unwrap();
                    let all = fixes.into_iter().map(|fix| {
                        let edits = &fix.edits["main.tex"];
                        let made = document.preview(edits, 0..document.text().len()).unwrap();
                        (fix.label, made.text)
                    });
                    all.collect::<Vec<_>>()
                });
                let labels: Vec<&str> = texts.iter().map(|(label, _)| label.as_str()).collect();
                assert_eq!(
                    labels,
                    ["間隔を詰める", "2列に折り返す", "全体を縮める", "2つの図に分ける"],
                    "{engine}"
                );
                for (number, (label, text)) in texts.iter().enumerate() {
                    let made = build(&base.join(format!("fix{number}")), engine, text, tools);
                    assert!(!made.log.contains("too large"), "{engine}: {label}");
                    assert!(!made.log.contains("Overfull \\hbox"), "{engine}: {label}");
                }
            });
        }
    });
    if kept.is_none() {
        let _ = std::fs::remove_dir_all(&base);
    }
}
