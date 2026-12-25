//! 同梱するパッケージを検証し、手元の配布物から文書を作って PDF にし、通れば承認を記録する。
//! `pack <templates> <作業フォルダ> <id> <zip>`

use std::path::Path;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use te_core::diagnostics;
use te_core::engine::{self, Job, Toolchain};
use te_core::fixes::Context;
use te_core::project::Project;
use te_core::template::{Library, Package};
use te_core::texlog;

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [templates, work, id, zip] = &arguments[..] else { panic!("引数が違う") };
    let library = Library::new(vec![templates.into()]);
    let package = Package::load(&Path::new(templates).join(id).join("1")).expect("読めない");
    let mut package = library.fill_original(&package, Path::new(zip)).expect("原本");
    let report = package.validate(&library);
    for issue in &report.issues {
        println!("{:?} {} {}", issue.severity, issue.place, issue.message);
    }
    for case in &report.cases {
        println!("{} {}", case.id, case.failure.as_deref().unwrap_or("OK"));
    }
    assert!(report.passed(), "検証に通らない");

    let target = Path::new(work).join(id);
    let root = package.create_document(&target).expect("文書を作れない");
    let mut project = Project::open(&root).expect("開けない");
    let profile = library.profile(&package);
    let recipe = package.recipe(None).expect("エンジンがない");
    let facts = diagnostics::facts(&project, Some(&recipe.engine));
    project.set_syntax(profile.syntax(&facts));
    let original = |path: &str| {
        let bytes = std::fs::read(package.original().join(path)).ok()?;
        project.document(path)?.encoding().decode(&bytes)
    };
    let context = Context {
        project: &project,
        profile: &profile,
        facts: &facts,
        original: &original,
        area: None,
    };
    let mut found = diagnostics::check(&project, &profile, &facts);
    found.extend(context.check_protected());
    let mut recipe = recipe;
    recipe.shell_escape = !package.manifest.shell_escape.is_empty();
    let job = Job {
        folder: project.folder.clone(),
        root: project.root().unwrap().to_owned(),
        recipe,
        tools: Toolchain::detect(None),
        quick: false,
    };
    let outcome = engine::run(&job, &Arc::default()).expect("動かせない");
    found.extend(diagnostics::from_log(&project, &texlog::parse(&outcome.log), 1, None));
    for d in &found {
        let place = d.file.as_deref().unwrap_or("-");
        println!("  {:?} {place}:{} {}", d.severity, d.line.map_or(0, |l| l + 1), d.message);
    }
    println!("{id} {:?}", outcome.pdf);
    assert!(outcome.success(), "PDF ができない");
    let time = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
    if !package.is_approved() || library.is_outdated(&package) {
        package.approve(&report, time).expect("承認");
    }
}
