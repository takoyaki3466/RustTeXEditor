//! 同梱するパッケージの試験。原本が手元にないときは、原本の要る部分を飛ばしたと表示する。

use std::collections::BTreeMap;
use std::path::Path;

use te_core::diagnostics;
use te_core::document::Edit;
use te_core::fixes::Context;
use te_core::project::Project;
use te_core::template::Library;

fn library() -> Library {
    Library::new(vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("../../templates")])
}

#[test]
fn every_package_is_valid_and_approved() {
    let library = library();
    let packages = library.list();
    assert_eq!(packages.len(), 5);
    for package in &packages {
        let report = package.validate(&library);
        assert!(report.passed(), "{} {report:?}", package.key());
        assert!(report.issues.is_empty(), "{} {report:?}", package.key());
        assert!(package.is_approved(), "{} が承認されていない", package.key());
        assert!(!library.profile(package).rules.is_empty());
    }
}

/// 作った文書の変更禁止の範囲を書き換えると見つかり、原本に戻せる。
#[test]
fn protected_regions_are_found_in_real_documents() {
    let library = library();
    let folder = std::env::temp_dir().join(format!("texeditor-real-{}", std::process::id()));
    for (key, file) in [("jikken2@1", "format10.tex"), ("jikken2-overleaf@1", "ceexp_style.sty")] {
        let package = library.find(key).unwrap();
        if !package.has_original() {
            eprintln!("原本がないため飛ばした：{key}");
            continue;
        }
        let target = folder.join(&package.manifest.id);
        let root = package.create_document(&target).unwrap();
        let mut project = Project::open(&root).unwrap();
        let profile = library.profile(&package);
        let facts = diagnostics::facts(&project, None);
        project.set_syntax(profile.syntax(&facts));
        let before = project.document(file).unwrap().to_bytes().unwrap();
        let originals: BTreeMap<String, String> = project
            .files
            .keys()
            .map(|path| (path.clone(), project.document(path).unwrap().text().to_owned()))
            .collect();
        let original = |path: &str| originals.get(path).cloned();
        let context = |project: &Project| {
            let context = Context {
                project,
                profile: &profile,
                facts: &facts,
                original: &original,
                area: None,
            };
            let found = context.check_protected();
            let fix = found.first().map(|found| context.fixes(found).remove(0));
            (found.len(), fix)
        };
        assert_eq!(context(&project).0, 0, "{key}");
        let at = project.document(file).unwrap().text().find("160mm").unwrap();
        project
            .apply(BTreeMap::from([(file.to_owned(), vec![Edit::new(at..at + 3, "170")])]), "x")
            .unwrap();
        let (count, fix) = context(&project);
        assert_eq!(count, 1, "{key}");
        project.apply(fix.unwrap().edits, "x").unwrap();
        assert_eq!(project.document(file).unwrap().to_bytes().unwrap(), before, "{key}");
    }
    let _ = std::fs::remove_dir_all(&folder);
}

/// 実験III のコードは、スタイルファイルの設定で枠が付いている。
#[test]
fn frames_set_in_the_style_file_are_found() {
    let library = library();
    let package = library.find("jikken3@1").unwrap();
    if !package.has_original() {
        eprintln!("原本がないため飛ばした");
        return;
    }
    let folder = std::env::temp_dir().join(format!("texeditor-frame-{}", std::process::id()));
    let mut project = Project::open(&package.create_document(&folder).unwrap()).unwrap();
    let profile = library.profile(&package);
    let facts = diagnostics::facts(&project, None);
    project.set_syntax(profile.syntax(&facts));
    let found = diagnostics::check(&project, &profile, &facts);
    assert!(found.iter().all(|found| found.rule != "code-frame"), "{found:?}");
    let _ = std::fs::remove_dir_all(&folder);
}

/// 作った文書は原本と同じで、原本は変わらず、書き換えられる。
#[test]
fn created_documents_match_the_originals() {
    let folder = std::env::temp_dir().join(format!("texeditor-new-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    for package in library().list() {
        if !package.has_original() {
            eprintln!("原本がないため飛ばした：{}", package.key());
            continue;
        }
        let target = folder.join(&package.manifest.name);
        let root = package.create_document(&target).unwrap();
        assert!(root.is_file(), "{}", package.key());
        for path in package.provenance.original.keys() {
            let made = target.join(path);
            let original = std::fs::read(package.original().join(path)).unwrap();
            assert_eq!(std::fs::read(&made).unwrap(), original, "{path}");
            assert!(!std::fs::metadata(&made).unwrap().permissions().readonly(), "{path}");
        }
        assert!(package.changed_originals().is_empty());
    }
    let _ = std::fs::remove_dir_all(&folder);
}
