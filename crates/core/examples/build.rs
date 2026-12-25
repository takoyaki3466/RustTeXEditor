//! フォルダを開いて PDF を作り、かかった時間と見つかった問題を出す。
//! `cargo run -p te-core --example build -- <フォルダか .tex> [エンジン] [--shell-escape]`

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use te_core::diagnostics::{self, Diagnostic};
use te_core::engine::{self, Job, Recipe, Toolchain};
use te_core::project::Project;
use te_core::rules::Profile;
use te_core::texlog;

fn show(found: &[Diagnostic]) {
    for d in found {
        let place = d.file.as_deref().unwrap_or("-");
        println!("  {:?} {place}:{} {}", d.severity, d.line.map_or(0, |l| l + 1), d.message);
    }
}

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let started = Instant::now();
    let project = Project::open(Path::new(&arguments[0])).expect("開けない");
    println!("開く {:?} 候補 {:?}", started.elapsed(), project.root_candidates());
    let root = project.root().expect("ルート文書を決められない").to_owned();
    let text = project.document(&root).unwrap().text();
    let chosen = arguments.get(1).filter(|a| !a.starts_with('-')).map(String::as_str);
    let mut recipe = Recipe::new(chosen.or(engine::guess(text)).expect("エンジン不明"));
    recipe.shell_escape = arguments.iter().any(|a| a == "--shell-escape");
    println!("静的な検査");
    show(&diagnostics::check(&project, &Profile::default(), &diagnostics::facts(&project, None)));
    let job = Job {
        folder: project.folder.clone(),
        root,
        recipe,
        tools: Toolchain::detect(None),
        quick: false,
    };
    let outcome = engine::run(&job, &Arc::default()).expect("動かせない");
    for step in &outcome.steps {
        println!("{} → {:?}", step.program, step.code);
        if step.program == "dvipdfmx" && step.code != Some(0) {
            println!("{}", step.output);
        }
    }
    println!("{:?} PDF {:?}", outcome.time, outcome.pdf);
    show(&diagnostics::from_log(&project, &texlog::parse(&outcome.log), 1, None));
}
