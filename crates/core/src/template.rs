//! テンプレートパッケージ。取り込み・検証・承認・文書の作成。
//!
//! 承認は、規則と設定の内容に結び付く。後から書き換えると、承認は外れる。

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::io::{self, Read, Seek};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use toml::Table;

use crate::create;
use crate::diagnostics::{self, Origin};
use crate::document::Document;
use crate::encoding::Encoding;
use crate::engine::{self, Recipe};
use crate::index::{Index, Syntax};
use crate::project::{self, Project, digest, hex, join, slashes, write_whole};
use crate::punctuation::{self, Place};
use crate::rules::{
    Action, Issue, Profile, Punctuation, Reader, Rule, SCHEMA, Severity, Status, parse_rules,
};
use crate::versions;

const MAX_FILES: usize = 5_000;
const MAX_FILE: u64 = 100 * 1024 * 1024;
const MAX_TOTAL: u64 = 400 * 1024 * 1024;
/// 規則などの文字のファイル。
const MAX_TEXT: u64 = 2 * 1024 * 1024;
pub(crate) const DRAFTS: &str = ".drafts";
/// 前の版から引き継いだ規則と試験。AI の答えで上書きされないように、分けて置く。
pub(crate) const CARRIED_RULES: &str = "rules/carried.toml";
pub(crate) const CARRIED_CASES: &str = "tests/carried.toml";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub usage: String,
    pub roots: Vec<String>,
    pub rules: Vec<String>,
    /// 継承元（`id@版`）
    pub extends: Option<String>,
    /// 使えるエンジン。先頭が初期値。
    pub engines: Vec<String>,
    pub driver: Option<String>,
    pub bibliography: Option<String>,
    pub arguments: Vec<String>,
    pub environment: BTreeMap<String, String>,
    pub max_runs: u32,
    /// 外部コマンドの実行が要る理由。要らなければ空。
    pub shell_escape: String,
    pub packages: Vec<String>,
    pub programs: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Provenance {
    pub created: u64,
    /// `import`・`manual`・`ai`
    pub method: String,
    pub sources: Vec<String>,
    /// 原本のファイルと SHA-256。
    pub original: BTreeMap<String, String>,
    pub unreadable: Vec<String>,
    pub approval: Option<Approval>,
    pub history: Vec<Event>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Approval {
    pub time: u64,
    /// 承認したときの内容。
    pub digest: String,
    /// 承認したときの、継承元の内容。継承していなければ空。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub base: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub time: u64,
    pub what: String,
}

#[derive(Clone, Debug)]
pub struct Package {
    pub folder: PathBuf,
    pub manifest: Manifest,
    pub rules: Vec<Rule>,
    pub provenance: Provenance,
    /// 読んだときに見つかったこと。
    pub issues: Vec<Issue>,
    digest: String,
}

pub(crate) fn read_text(path: &Path) -> io::Result<String> {
    if fs::metadata(path)?.len() > MAX_TEXT {
        return Err(io::Error::other("大きすぎます"));
    }
    fs::read_to_string(path)
}

/// フォルダの名前に使える ID か。
fn is_id(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 64
        && !text.starts_with('.')
        && !text.ends_with('.')
        && text.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
}

fn parse_manifest(text: &str, issues: &mut Vec<Issue>) -> Option<Manifest> {
    let place = "manifest.toml";
    let table: Table = match text.parse() {
        Ok(table) => table,
        Err(error) => {
            issues.push(Issue::error(place, format!("TOML として読めません（{error}）")));
            return None;
        }
    };
    let schema = table.get("schema").and_then(toml::Value::as_integer);
    if schema != Some(SCHEMA) {
        issues.push(Issue::error(
            place,
            match schema {
                Some(schema) => {
                    format!("スキーマ {schema} には対応していません（対応は {SCHEMA}）")
                }
                None => "schema がありません".to_owned(),
            },
        ));
        return None;
    }
    let mut reader = Reader::new(table, place, issues);
    reader.table.remove("schema");
    let mut manifest = Manifest {
        id: reader.required("id"),
        name: reader.required("name"),
        version: reader.required("version"),
        description: reader.text("description"),
        usage: reader.text("usage"),
        roots: reader.list("roots"),
        rules: reader.list("rules"),
        extends: Some(reader.text("extends")).filter(|text| !text.is_empty()),
        ..Manifest::default()
    };
    if !is_id(&manifest.id) || !is_id(&manifest.version) {
        reader.fail("id と version は、英数字と「-」「_」「.」で書きます");
    }
    let engine = reader.section("engine");
    let requires = reader.section("requires");
    for name in manifest.rules.iter().chain(&manifest.roots) {
        if join("", name).as_deref() != Some(name) {
            reader.fail(format!("「{name}」はパッケージの外を指しています"));
        }
    }
    let good = reader.finish();
    let mut reader = Reader::new(engine, "manifest.toml の engine", issues);
    manifest.engines = reader.list("programs");
    manifest.driver = Some(reader.text("driver")).filter(|text| !text.is_empty());
    manifest.bibliography = Some(reader.text("bibliography")).filter(|text| !text.is_empty());
    manifest.arguments = reader.list("arguments");
    manifest.max_runs = if reader.table.contains_key("max_runs") {
        reader.number("max_runs", 1..=8) as u32
    } else {
        4
    };
    manifest.shell_escape = reader.text("shell_escape");
    for (name, value) in reader.section("environment") {
        match value.as_str() {
            Some(value) if engine::ENVIRONMENT.contains(&name.as_str()) => {
                manifest.environment.insert(name, value.to_owned());
            }
            _ => reader.fail(format!("環境変数「{name}」は指定できません")),
        }
    }
    for name in &manifest.engines {
        if !engine::ENGINES.contains(&name.as_str()) {
            reader.fail(format!("エンジン「{name}」は使えません"));
        }
    }
    for name in manifest.driver.iter().chain(&manifest.bibliography) {
        if !engine::TOOLS.contains(&name.as_str()) {
            reader.fail(format!("プログラム「{name}」は使えません"));
        }
    }
    for argument in &manifest.arguments {
        if !engine::is_allowed_argument(argument) {
            reader.fail(format!("起動引数「{argument}」は使えません"));
        }
    }
    let good = reader.finish() && good;
    let mut reader = Reader::new(requires, "manifest.toml の requires", issues);
    manifest.packages = reader.list("packages");
    manifest.programs = reader.list("programs");
    (reader.finish() && good).then_some(manifest)
}

impl Package {
    pub fn load(folder: &Path) -> io::Result<Self> {
        let text = read_text(&folder.join("manifest.toml"))?;
        let mut issues = Vec::new();
        let manifest = parse_manifest(&text, &mut issues);
        let broken = manifest.is_none();
        let manifest = manifest.unwrap_or_default();
        let mut contents = text.into_bytes();
        let mut rules: Vec<Rule> = Vec::new();
        for file in &manifest.rules {
            match read_text(&folder.join(file)) {
                Ok(text) => {
                    rules.extend(parse_rules(&text, file, &mut issues));
                    contents.extend(text.into_bytes());
                }
                Err(error) => issues.push(Issue::error(file, format!("読めません（{error}）"))),
            }
        }
        let mut seen = HashSet::new();
        for rule in &mut rules {
            rule.package = format!("{}@{}", manifest.id, manifest.version);
            if !seen.insert(rule.id.clone()) {
                issues.push(Issue::error(rule.id.clone(), "同じ ID の規則があります"));
            }
        }
        for extra in ["conversion-guide.md", "tests/cases.toml", CARRIED_CASES] {
            contents.extend(fs::read(folder.join(extra)).unwrap_or_default());
        }
        let provenance = match read_text(&folder.join("provenance.toml")) {
            Ok(text) => toml::from_str(&text).unwrap_or_else(|error| {
                issues.push(Issue::error("provenance.toml", format!("読めません（{error}）")));
                Provenance::default()
            }),
            Err(_) => Provenance::default(),
        };
        if broken && issues.is_empty() {
            issues.push(Issue::error("manifest.toml", "読めません"));
        }
        let digest = hex(&digest(&contents));
        Ok(Self { folder: folder.to_owned(), manifest, rules, provenance, issues, digest })
    }

    pub fn key(&self) -> String {
        format!("{}@{}", self.manifest.id, self.manifest.version)
    }

    pub fn has_errors(&self) -> bool {
        self.issues.iter().any(|issue| issue.severity == Severity::Error)
    }

    /// いまの内容が承認されている。
    pub fn is_approved(&self) -> bool {
        !self.has_errors()
            && self.provenance.approval.as_ref().is_some_and(|a| a.digest == self.digest)
    }

    pub fn is_draft(&self) -> bool {
        self.folder.parent().and_then(Path::parent).and_then(Path::file_name)
            == Some(std::ffi::OsStr::new(DRAFTS))
    }

    pub fn original(&self) -> PathBuf {
        self.folder.join("original")
    }

    /// 文書の `path` の元になった原本。
    pub fn original_of(&self, path: &str) -> PathBuf {
        let same = self.original().join(path);
        if same.is_file() {
            return same;
        }
        self.original().join(document_base(self.provenance.original.keys()) + path)
    }

    /// 原本がそろっていて、文書を作れる。
    pub fn has_original(&self) -> bool {
        !self.provenance.original.is_empty()
            && self.provenance.original.keys().all(|path| self.original().join(path).is_file())
    }

    /// 取り込んだときから変わった原本。
    pub fn changed_originals(&self) -> Vec<String> {
        self.provenance
            .original
            .iter()
            .filter(|(path, hash)| {
                fs::read(self.original().join(path))
                    .is_ok_and(|bytes| hex(&digest(&bytes)) != **hash)
            })
            .map(|(path, _)| path.clone())
            .collect()
    }

    pub fn recipe(&self, engine: Option<&str>) -> Option<Recipe> {
        let manifest = &self.manifest;
        let engine = engine
            .filter(|engine| manifest.engines.iter().any(|known| known == engine))
            .or(manifest.engines.first().map(String::as_str))?;
        let mut recipe = Recipe::new(engine);
        recipe.driver = recipe.driver.and(manifest.driver.clone().or(Some("dvipdfmx".into())));
        recipe.bibliography.clone_from(&manifest.bibliography);
        recipe.arguments.clone_from(&manifest.arguments);
        recipe.environment.clone_from(&manifest.environment);
        recipe.max_runs = manifest.max_runs;
        Some(recipe)
    }

    pub(crate) fn save_provenance(&self) -> io::Result<()> {
        let text = toml::to_string(&self.provenance).map_err(io::Error::other)?;
        write_whole(&self.folder.join("provenance.toml"), text.as_bytes())
    }

    /// 内容を確かめたうえで承認する。間違いがあれば断る。
    pub fn approve(&mut self, report: &Report, time: u64) -> io::Result<()> {
        if self.has_errors() || !report.passed() {
            return Err(io::Error::other("検査に通っていないため、承認できません"));
        }
        self.provenance.approval =
            Some(Approval { time, digest: self.digest.clone(), base: report.base.clone() });
        self.provenance.history.push(Event { time, what: "承認".into() });
        self.save_provenance()
    }

    /// 原本を写して、`target` に新しい文書を置く。同じ名前のファイルがあれば、何も置かない。
    pub fn create_document(&self, target: &Path) -> io::Result<PathBuf> {
        if !self.has_original() {
            return Err(io::Error::other("原本を取り込んでいません"));
        }
        let base = document_base(self.provenance.original.keys());
        let inside = |path: &str| path.strip_prefix(base.as_str()).map(str::to_owned);
        let root = self.manifest.roots.first().map(|root| {
            inside(root).ok_or_else(|| io::Error::other("最初に読むファイルが原本にありません"))
        });
        let root = root.transpose()?;
        create::within(target, |made| {
            for path in self.provenance.original.keys() {
                let path =
                    join("", path).ok_or_else(|| io::Error::other("原本の名前が不正です"))?;
                // 配布物に混ざった、このアプリの設定は写さない。
                if path.split('/').next() == Some(project::DATA) {
                    continue;
                }
                let Some(name) = inside(&path) else { continue };
                let mut from = fs::File::open(self.original().join(&path))?;
                made.file(&target.join(name), &mut from)?;
            }
            made.settings(&project::Settings {
                root: root.clone(),
                template: Some(self.key()),
                ..project::Settings::default()
            })
        })?;
        Ok(root.map_or_else(|| target.to_owned(), |root| target.join(root)))
    }

    // ---- 検証 ----

    /// 規則の間違い・依存・競合・試験を確かめる。コンパイルは含まない。
    pub fn validate(&self, library: &Library) -> Report {
        let mut report = Report { issues: self.issues.clone(), ..Report::default() };
        let mut add = |issue| report.issues.push(issue);
        if self.manifest.engines.is_empty() && !self.provenance.original.is_empty() {
            add(Issue::error("manifest.toml", "使えるエンジンがありません"));
        }
        for root in &self.manifest.roots {
            if !self.provenance.original.contains_key(root) {
                add(Issue::error("manifest.toml", format!("原本に「{root}」がありません")));
            }
        }
        for path in self.changed_originals() {
            add(Issue::error(path, "原本が変わっています"));
        }
        let layers = library.layers(self);
        let ids: HashSet<&str> = match &layers {
            Ok(layers) => layers.iter().flatten().map(|rule| rule.id.as_str()).collect(),
            Err(_) => self.rules.iter().map(|rule| rule.id.as_str()).collect(),
        };
        let (cases, problems) = self.cases();
        problems.into_iter().for_each(&mut add);
        let known: HashSet<&str> = cases.iter().map(|case| case.id.as_str()).collect();
        for rule in &self.rules {
            for need in rule.needs.iter().filter(|need| !ids.contains(need.as_str())) {
                add(Issue::error(rule.id.clone(), format!("必要な規則「{need}」がありません")));
            }
            for test in rule.tests.iter().filter(|test| !known.contains(test.as_str())) {
                add(Issue::error(rule.id.clone(), format!("試験「{test}」がありません")));
            }
            if rule.status == Status::Verified && rule.tests.is_empty() && can_test(&rule.action) {
                add(Issue::warning(rule.id.clone(), "試験がないまま、検証済みになっています"));
            }
        }
        report.base = library.base_digest(self);
        match layers.map(Profile::merge) {
            Ok(profile) => {
                profile.conflicts.iter().cloned().for_each(&mut add);
                report.cases = cases.iter().map(|case| self.run_case(case, &profile)).collect();
            }
            Err(issue) => report.issues.push(issue),
        }
        report
    }

    /// 自分の試験を、`package` のものとして `profile` で動かす。
    pub(crate) fn run_cases(&self, package: &Self, profile: &Profile) -> Vec<CaseResult> {
        self.cases().0.iter().map(|case| package.run_case(case, profile)).collect()
    }

    fn cases(&self) -> (Vec<Case>, Vec<Issue>) {
        let (mut cases, mut issues) = self.cases_in("tests/cases.toml");
        let (carried, problems) = self.cases_in(CARRIED_CASES);
        cases.extend(carried);
        issues.extend(problems);
        (cases, issues)
    }

    fn cases_in(&self, place: &str) -> (Vec<Case>, Vec<Issue>) {
        let mut issues = Vec::new();
        let Ok(text) = read_text(&self.folder.join(place)) else { return (Vec::new(), issues) };
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Cases {
            #[serde(default)]
            case: Vec<Case>,
        }
        match toml::from_str::<Cases>(&text) {
            Ok(cases) => (cases.case, issues),
            Err(error) => {
                issues.push(Issue::error(place, format!("読めません（{error}）")));
                (Vec::new(), issues)
            }
        }
    }

    fn run_case(&self, case: &Case, profile: &Profile) -> CaseResult {
        let result = match case.kind {
            CaseKind::Diagnose => self.diagnose_case(case, profile),
            CaseKind::Convert => convert_case(case, profile),
        };
        CaseResult { id: case.id.clone(), failure: result.err() }
    }

    fn diagnose_case(&self, case: &Case, profile: &Profile) -> Result<(), String> {
        let folder = Scratch::new().map_err(|error| error.to_string())?;
        fs::write(folder.0.join("main.tex"), &case.source).map_err(|error| error.to_string())?;
        let mut project = Project::open(&folder.0).map_err(|error| error.to_string())?;
        project.settings.root = Some("main.tex".into());
        let engine = self.manifest.engines.first().map(String::as_str);
        let facts = diagnostics::facts(&project, engine);
        project.set_syntax(profile.syntax(&facts));
        let found: BTreeSet<String> = diagnostics::check(&project, profile, &facts)
            .into_iter()
            .filter(|found| matches!(found.origin, Origin::Template(_)))
            .map(|found| found.rule)
            .collect();
        let expected: BTreeSet<String> = case.expect.iter().cloned().collect();
        if found == expected {
            return Ok(());
        }
        let list = |names: &BTreeSet<String>| {
            if names.is_empty() {
                "なし".to_owned()
            } else {
                names.iter().cloned().collect::<Vec<_>>().join("、")
            }
        };
        Err(format!("見つかるはずの問題は {}、実際は {}", list(&expected), list(&found)))
    }
}

fn can_test(action: &Action) -> bool {
    matches!(
        action,
        Action::HeadingDepth { .. }
            | Action::RequireSection { .. }
            | Action::CaptionPosition { .. }
            | Action::RequireReference { .. }
            | Action::Punctuation { .. }
            | Action::ForbidCommand { .. }
            | Action::RequireCommand { .. }
            | Action::SectionOrder { .. }
            | Action::TitleEnd { .. }
            | Action::RewriteCommand { .. }
            | Action::OnePage { .. }
    )
}

fn convert_case(case: &Case, profile: &Profile) -> Result<(), String> {
    let style = Punctuation::parse(&case.to).ok_or("to は comma か kuten で書きます")?;
    let mut document = Document::from_text(&case.source);
    let syntax: Syntax = profile.syntax(&crate::rules::Facts::default());
    document.set_verbatim(syntax.verbatim.clone());
    let index = Index::build(&document, &syntax);
    let survey = punctuation::survey(&case.source, &index, &syntax, 0..case.source.len());
    let places = [Place::Body, Place::Heading, Place::Caption, Place::Argument];
    let edits = punctuation::edits(&case.source, &survey, &places, style);
    document.apply(edits, "試験").map_err(|error| error.to_string())?;
    if document.text() == case.result {
        Ok(())
    } else {
        Err(format!("変換の結果が違います：{}", document.text().trim()))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum CaseKind {
    Diagnose,
    Convert,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    id: String,
    kind: CaseKind,
    source: String,
    /// 見つかるはずの規則の ID。
    #[serde(default)]
    expect: Vec<String>,
    #[serde(default)]
    to: String,
    #[serde(default)]
    result: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaseResult {
    pub id: String,
    pub failure: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Report {
    pub issues: Vec<Issue>,
    pub cases: Vec<CaseResult>,
    /// 検証したときの、継承元の内容。
    pub base: String,
}

impl Report {
    pub fn passed(&self) -> bool {
        self.issues.iter().all(|issue| issue.severity != Severity::Error)
            && self.cases.iter().all(|case| case.failure.is_none())
    }
}

/// 終わると消える作業フォルダ。
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> io::Result<Self> {
        use std::sync::atomic::{AtomicU32, Ordering};
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let folder =
            std::env::temp_dir().join(format!("texeditor-{}-{number}", std::process::id()));
        fs::create_dir_all(&folder)?;
        Ok(Self(folder))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// パッケージの置き場所。`folders` は、先にあるものほど優先する。取り込みは先頭に行う。
#[derive(Clone, Debug)]
pub struct Library {
    pub folders: Vec<PathBuf>,
}

impl Library {
    pub fn new(folders: Vec<PathBuf>) -> Self {
        Self { folders }
    }

    /// 登録済みと、確認待ちのもの。
    pub fn list(&self) -> Vec<Package> {
        let mut found: Vec<Package> = Vec::new();
        for folder in &self.folders {
            for base in [folder.clone(), folder.join(DRAFTS)] {
                for id in folders_in(&base) {
                    for version in folders_in(&id) {
                        if let Ok(package) = Package::load(&version)
                            && !found.iter().any(|known| {
                                known.key() == package.key()
                                    && known.is_draft() == package.is_draft()
                            })
                        {
                            found.push(package);
                        }
                    }
                }
            }
        }
        found.sort_by(|a, b| {
            (&a.manifest.name, &b.manifest.version).cmp(&(&b.manifest.name, &a.manifest.version))
        });
        found
    }

    /// 承認済みのパッケージ。
    pub fn find(&self, key: &str) -> Option<Package> {
        let (id, version) = key.split_once('@')?;
        if !is_id(id) || !is_id(version) {
            return None;
        }
        self.folders
            .iter()
            .filter_map(|folder| Package::load(&folder.join(id).join(version)).ok())
            .find(|package| package.key() == key && package.is_approved())
    }

    /// 継承元から順に並べた規則。
    pub fn layers(&self, package: &Package) -> Result<Vec<Vec<Rule>>, Issue> {
        let mut layers = vec![package.rules.clone()];
        let mut seen = vec![package.key()];
        let mut next = package.manifest.extends.clone();
        while let Some(key) = next {
            if seen.contains(&key) {
                return Err(Issue::error(
                    "manifest.toml",
                    format!("「{key}」の継承が輪になっています"),
                ));
            }
            let parent = self.find(&key).ok_or_else(|| {
                Issue::error("manifest.toml", format!("継承元「{key}」が登録されていません"))
            })?;
            seen.push(key);
            layers.insert(0, parent.rules.clone());
            next = parent.manifest.extends;
        }
        Ok(layers)
    }

    /// 継承元すべての内容をまとめたハッシュ。継承していなければ空。
    pub(crate) fn base_digest(&self, package: &Package) -> String {
        let mut whole = String::new();
        let mut seen = vec![package.key()];
        let mut next = package.manifest.extends.clone();
        while let Some(key) = next.filter(|key| !seen.contains(key)) {
            let Some(parent) = self.find(&key) else { return "なし".into() };
            whole += &parent.digest;
            seen.push(key);
            next = parent.manifest.extends;
        }
        if whole.is_empty() { whole } else { hex(&digest(whole.as_bytes())) }
    }

    pub fn profile(&self, package: &Package) -> Profile {
        self.layers(package)
            .map(Profile::merge)
            .unwrap_or_else(|issue| Profile { conflicts: vec![issue], ..Profile::default() })
    }

    /// フォルダか zip を取り込み、確認待ちとして置く。元のファイルは変えない。
    pub fn import(&self, source: &Path, time: u64) -> io::Result<Package> {
        let files = collect(source)?;
        let mut manifest = guess_manifest(source, &files.found);
        let base = self.folders.first().ok_or_else(|| io::Error::other("置き場所がありません"))?;
        // 同じ名前があれば、番号を足す。
        let first = manifest.version.clone();
        let mut number = 2;
        let folder = loop {
            let place = |base: &Path| base.join(&manifest.id).join(&manifest.version);
            if !place(base).exists() && !place(&base.join(DRAFTS)).exists() {
                break place(&base.join(DRAFTS));
            }
            manifest.version = format!("{first}-{number}");
            number += 1;
        };
        let mut provenance = Provenance {
            created: time,
            method: "import".into(),
            sources: vec![name_of(source)],
            unreadable: files.skipped,
            history: vec![Event { time, what: "取り込み".into() }],
            ..Provenance::default()
        };
        for (path, bytes) in &files.found {
            store_original(&folder.join("original"), path, bytes)?;
            provenance.original.insert(path.clone(), hex(&digest(bytes)));
        }
        fs::create_dir_all(folder.join("rules"))?;
        fs::create_dir_all(folder.join("tests"))?;
        write_whole(&folder.join("manifest.toml"), write_manifest(&manifest).as_bytes())?;
        write_whole(&folder.join("rules/structure.toml"), guess_rules(&files.found).as_bytes())?;
        write_whole(&folder.join("tests/cases.toml"), b"")?;
        write_whole(&folder.join("conversion-guide.md"), guide(&manifest).as_bytes())?;
        let text = toml::to_string(&provenance).map_err(io::Error::other)?;
        write_whole(&folder.join("provenance.toml"), text.as_bytes())?;
        Package::load(&folder)
    }

    /// 規則だけのパッケージに、手元の配布物から原本を入れる。中身が同じファイルだけを使う。
    pub fn fill_original(&self, package: &Package, source: &Path) -> io::Result<Package> {
        let files = collect(source)?;
        let by_hash: BTreeMap<String, &Vec<u8>> =
            files.found.iter().map(|(_, bytes)| (hex(&digest(bytes)), bytes)).collect();
        let missing: Vec<&String> = package
            .provenance
            .original
            .iter()
            .filter(|(_, hash)| !by_hash.contains_key(*hash))
            .map(|(path, _)| path)
            .collect();
        if let Some(first) = missing.first() {
            return Err(io::Error::other(format!(
                "この中に「{first}」と同じ内容のファイルがありません"
            )));
        }
        let base = self.folders.first().ok_or_else(|| io::Error::other("置き場所がありません"))?;
        let folder = base.join(&package.manifest.id).join(&package.manifest.version);
        if folder != package.folder {
            copy_folder(&package.folder, &folder)?;
        }
        for (path, hash) in &package.provenance.original {
            let path = join("", path).ok_or_else(|| io::Error::other("原本の名前が不正です"))?;
            store_original(&folder.join("original"), &path, by_hash[hash])?;
        }
        Package::load(&folder)
    }

    /// 確認待ちのものを承認し、登録する。前からある版には触れない。
    pub fn register(&self, package: &mut Package, report: &Report, time: u64) -> io::Result<()> {
        let drafts = package.folder.ancestors().nth(2).map(Path::to_owned);
        let (true, Some(base)) = (package.is_draft(), drafts.as_deref().and_then(Path::parent))
        else {
            return package.approve(report, time);
        };
        let target = base.join(&package.manifest.id).join(&package.manifest.version);
        if target.exists() {
            return Err(io::Error::other("同じ版がすでに登録されています"));
        }
        package.approve(report, time)?;
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::rename(&package.folder, &target)?;
        *package = Package::load(&target)?;
        Ok(())
    }

    /// AI に渡すものを、フォルダに書き出す。送信はしない。書いたファイルの一覧を返す。
    pub fn export_request(&self, package: &Package, target: &Path) -> io::Result<Vec<String>> {
        if fs::read_dir(target).is_ok_and(|mut entries| entries.next().is_some()) {
            return Err(io::Error::other("フォルダが空ではありません"));
        }
        fs::create_dir_all(target.join("answer/rules"))?;
        let mut written = Vec::new();
        for path in package.provenance.original.keys() {
            let Some(path) = join("", path) else { continue };
            let from = package.original().join(&path);
            if from.is_file() {
                let to = target.join("original").join(&path);
                if let Some(folder) = to.parent() {
                    fs::create_dir_all(folder)?;
                }
                fs::write(&to, fs::read(&from)?)?;
                written.push(format!("original/{path}"));
            }
        }
        fs::copy(package.folder.join("manifest.toml"), target.join("manifest.toml"))?;
        fs::write(target.join("依頼文.md"), request())?;
        fs::write(target.join("書き方.md"), schema_guide())?;
        written.extend(["manifest.toml", "依頼文.md", "書き方.md"].map(str::to_owned));
        Ok(written)
    }

    /// 前の版との違いを添えて、AI に渡すものを書き出す。
    pub fn export_difference(
        &self,
        old: &Package,
        new: &Package,
        target: &Path,
    ) -> io::Result<Vec<String>> {
        let text = versions::describe(old, &versions::compare(self, old, new))?;
        let mut written = self.export_request(new, target)?;
        fs::write(target.join("差分.md"), text)?;
        written.push("差分.md".into());
        Ok(written)
    }

    /// AI の答えを取り込む。規則はすべて未確認に戻し、承認も外す。
    pub fn import_answer(
        &self,
        package: &Package,
        folder: &Path,
        time: u64,
    ) -> io::Result<Package> {
        let answer =
            Some(folder.join("answer")).filter(|f| f.is_dir()).unwrap_or(folder.to_owned());
        let mut files: Vec<(String, String)> = Vec::new();
        for name in ["conversion-guide.md", "tests/cases.toml"] {
            if let Ok(text) = read_text(&answer.join(name)) {
                files.push((name.to_owned(), text));
            }
        }
        for entry in fs::read_dir(answer.join("rules"))?.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let stem = name.strip_suffix(".toml").unwrap_or("");
            if entry.file_type()?.is_file() && is_id(stem) {
                // 引き継いだ規則のファイルには、重ねない。
                let place = match format!("rules/{name}") {
                    place if place == CARRIED_RULES => "rules/answer.toml".to_owned(),
                    place => place,
                };
                files.push((place, read_text(&entry.path())?));
            }
        }
        let rules: Vec<String> = files
            .iter()
            .map(|(name, _)| name.clone())
            .filter(|n| n.starts_with("rules/"))
            .collect();
        if rules.is_empty() {
            return Err(io::Error::other("answer/rules に規則がありません"));
        }
        let mut issues = Vec::new();
        for (name, text) in &mut files {
            if name.starts_with("rules/") {
                *text = unverified(text, name, &mut issues);
            }
        }
        if let Some(issue) = issues.first() {
            return Err(io::Error::other(format!("{}：{}", issue.place, issue.message)));
        }
        for (name, text) in &files {
            let path = package.folder.join(name);
            if let Some(folder) = path.parent() {
                fs::create_dir_all(folder)?;
            }
            write_whole(&path, text.as_bytes())?;
        }
        let mut manifest = package.manifest.clone();
        manifest.rules = rules;
        let mut answered = Vec::new();
        for (name, text) in files.iter().filter(|(name, _)| name.starts_with("rules/")) {
            let found = parse_rules(text, name, &mut Vec::new());
            answered.extend(found.into_iter().map(|rule| rule.id));
        }
        if versions::settle_carried(&package.folder, &answered)?
            && !manifest.rules.iter().any(|file| file == CARRIED_RULES)
        {
            manifest.rules.push(CARRIED_RULES.into());
        }
        write_whole(&package.folder.join("manifest.toml"), write_manifest(&manifest).as_bytes())?;
        let mut next = Package::load(&package.folder)?;
        next.provenance.method = "ai".into();
        next.provenance.approval = None;
        next.provenance.history.push(Event { time, what: "AI の答えを取り込み".into() });
        next.save_provenance()?;
        Ok(next)
    }
}

/// 規則の状態を「未確認」に書き直す。AI が「検証済み」と書いても、そのまま信じない。
fn unverified(text: &str, name: &str, issues: &mut Vec<Issue>) -> String {
    let mut table: Table = match text.parse() {
        Ok(table) => table,
        Err(error) => {
            issues.push(Issue::error(name, format!("TOML として読めません（{error}）")));
            return String::new();
        }
    };
    if let Some(rules) = table.get_mut("rule").and_then(toml::Value::as_array_mut) {
        for rule in rules.iter_mut().filter_map(toml::Value::as_table_mut) {
            rule.insert("status".into(), "unverified".into());
        }
    }
    toml::to_string(&table).unwrap_or_default()
}

/// 1つの規則の状態だけを書き換える。ほかの書き方やコメントは残す。
pub fn set_status(package: &Package, id: &str, status: Status) -> io::Result<Package> {
    for file in &package.manifest.rules {
        let path = package.folder.join(file);
        let text = read_text(&path)?;
        let mut inside = false;
        let mut found = false;
        let mut start = 0;
        let mut lines: Vec<String> = Vec::new();
        for line in text.lines() {
            if line.trim_start().starts_with('[') && line.trim() == "[[rule]]" {
                inside = false;
                start = lines.len() + 1;
            }
            let value = |key: &str| {
                let (name, value) = line.split_once('=')?;
                (name.trim() == key).then(|| value.trim().trim_matches('"').to_owned())
            };
            if value("id").as_deref() == Some(id) {
                inside = true;
                found = true;
                // 先に書かれた status も消す。
                let head: Vec<String> = lines.split_off(start);
                lines.extend(head.into_iter().filter(|line| {
                    line.split_once('=').is_none_or(|(name, _)| name.trim() != "status")
                }));
                lines.push(line.to_owned());
                lines.push(format!("status = \"{}\"", status.name()));
                continue;
            }
            if inside && line.trim_start().starts_with('[') {
                inside = false;
            }
            if inside && value("status").is_some() {
                continue;
            }
            lines.push(line.to_owned());
        }
        if found {
            write_whole(&path, (lines.join("\n") + "\n").as_bytes())?;
            return Package::load(&package.folder);
        }
    }
    Err(io::Error::other("規則がありません"))
}

fn folders_in(folder: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter(|entry| !entry.file_name().to_string_lossy().starts_with('.'))
        .map(|entry| entry.path())
        .collect();
    found.sort();
    found
}

pub(crate) fn copy_folder(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)?.flatten() {
        let target = to.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_folder(&entry.path(), &target)?;
        } else if kind.is_file() {
            fs::write(&target, fs::read(entry.path())?)?;
        }
    }
    Ok(())
}

pub(crate) fn store_original(folder: &Path, path: &str, bytes: &[u8]) -> io::Result<()> {
    let path = folder.join(path);
    if fs::read(&path).is_ok_and(|known| known == bytes) {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&path, bytes)?;
    let mut permissions = fs::metadata(&path)?.permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&path, permissions)
}

/// 文書の中身が始まるところ（空か、`/` で終わる）。選んだフォルダの直下に置くために外す。
fn document_base<'a>(paths: impl Iterator<Item = &'a String> + Clone) -> String {
    let mut base = String::new();
    loop {
        let has = |name: &str| paths.clone().any(|path| *path == format!("{base}{name}"));
        // このアプリのテンプレートをフォルダごと取り込んだものは、原本だけが文書になる。
        if has("manifest.toml") && has("provenance.toml") {
            let original = format!("{base}original/");
            if paths.clone().any(|path| path.starts_with(&original)) {
                base = original;
                continue;
            }
        }
        // 全体を包んでいるだけのフォルダは外す。
        let mut inner = paths.clone().filter_map(|path| path.strip_prefix(base.as_str()));
        let Some((first, _)) = inner.next().and_then(|path| path.split_once('/')) else {
            return base;
        };
        let wrapper = format!("{first}/");
        if !inner.all(|path| path.starts_with(&wrapper)) {
            return base;
        }
        base += &wrapper;
    }
}

fn name_of(path: &Path) -> String {
    path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()
}

// ---- 取り込み ----

#[derive(Default)]
struct Collected {
    found: Vec<(String, Vec<u8>)>,
    skipped: Vec<String>,
    total: u64,
}

impl Collected {
    fn add(&mut self, path: String, bytes: Vec<u8>) -> io::Result<()> {
        self.total += bytes.len() as u64;
        if self.found.len() >= MAX_FILES || self.total > MAX_TOTAL {
            return Err(io::Error::other("ファイルが多すぎるか、大きすぎます"));
        }
        if !self.found.iter().any(|(known, _)| known.eq_ignore_ascii_case(&path)) {
            self.found.push((path, bytes));
        }
        Ok(())
    }
}

fn is_noise(path: &str) -> bool {
    path.split('/').any(|part| part.starts_with('.') || part == "__MACOSX" || part == "Thumbs.db")
}

fn collect(source: &Path) -> io::Result<Collected> {
    let mut files = Collected::default();
    if source.is_dir() {
        let mut folders = vec![source.to_owned()];
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(&folder)? {
                let entry = entry?;
                let kind = entry.file_type()?;
                let path = entry.path();
                let name = slashes(path.strip_prefix(source).unwrap_or(&path));
                if is_noise(&name) {
                    continue;
                }
                if kind.is_dir() {
                    folders.push(path);
                } else if !kind.is_file() || entry.metadata()?.len() > MAX_FILE {
                    files.skipped.push(name);
                } else {
                    match fs::read(&path) {
                        Ok(bytes) => files.add(name, bytes)?,
                        Err(_) => files.skipped.push(name),
                    }
                }
            }
        }
    } else {
        unpack(fs::File::open(source)?, "", 0, &mut files)?;
    }
    files.found.sort();
    if files.found.is_empty() {
        return Err(io::Error::other("取り込めるファイルがありません"));
    }
    Ok(files)
}

fn unpack(
    source: impl Read + Seek,
    prefix: &str,
    depth: u32,
    files: &mut Collected,
) -> io::Result<()> {
    let mut archive = zip::ZipArchive::new(source).map_err(io::Error::other)?;
    if archive.len() > MAX_FILES {
        return Err(io::Error::other("ファイルが多すぎます"));
    }
    for number in 0..archive.len() {
        let entry = match archive.by_index(number) {
            Ok(entry) => entry,
            Err(_) => {
                files.skipped.push(format!("{prefix}{} 番目のファイル", number + 1));
                continue;
            }
        };
        if entry.is_dir() {
            continue;
        }
        let raw = entry.name_raw();
        // 日本語版 Windows で作った zip は、名前が Shift_JIS で入っている。
        let name = match std::str::from_utf8(raw) {
            Ok(name) => name.to_owned(),
            Err(_) => Encoding::ShiftJis
                .decode(raw)
                .unwrap_or_else(|| String::from_utf8_lossy(raw).into_owned()),
        };
        // フォルダの外へ出る名前は使わない。
        let Some(path) = join("", &name).filter(|path| !path.is_empty()) else {
            files.skipped.push(name);
            continue;
        };
        if is_noise(&path) {
            continue;
        }
        let path = format!("{prefix}{path}");
        let mut bytes = Vec::new();
        // 書いてある大きさは信用せず、実際に読んだ量で止める。
        let limit = MAX_FILE.min(MAX_TOTAL.saturating_sub(files.total));
        if entry.take(limit + 1).read_to_end(&mut bytes).is_err() {
            files.skipped.push(path);
            continue;
        }
        if bytes.len() as u64 > limit {
            return Err(io::Error::other(format!("「{path}」が大きすぎます")));
        }
        if path.to_ascii_lowercase().ends_with(".zip") && depth < 2 {
            let inner = format!("{}/", &path[..path.len() - 4]);
            if unpack(io::Cursor::new(&bytes), &inner, depth + 1, files).is_ok() {
                continue;
            }
        }
        files.add(path, bytes)?;
    }
    Ok(())
}

pub(crate) fn sources(files: &[(String, Vec<u8>)]) -> impl Iterator<Item = (&String, String)> {
    files.iter().filter_map(|(path, bytes)| {
        let extension = path.rsplit_once('.')?.1.to_ascii_lowercase();
        if !matches!(extension.as_str(), "tex" | "sty" | "cls") {
            return None;
        }
        let encoding = match crate::encoding::detect(bytes) {
            crate::encoding::Detected::Certain(encoding) => encoding,
            crate::encoding::Detected::Ambiguous(found) => *found.first()?,
            crate::encoding::Detected::Unknown => return None,
        };
        Some((path, encoding.decode(bytes)?))
    })
}

/// ソースから読み取れることだけを書く。残りは人か AI が埋める。
fn guess_manifest(source: &Path, files: &[(String, Vec<u8>)]) -> Manifest {
    let title = source.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut id: String = title
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' })
        .collect();
    id = id.split('-').filter(|part| !part.is_empty()).collect::<Vec<_>>().join("-");
    id.truncate(48);
    if id.is_empty() {
        id = "template".into();
    }
    let mut manifest = Manifest {
        id,
        name: title,
        version: "1".into(),
        rules: vec!["rules/structure.toml".into()],
        max_runs: 4,
        ..Manifest::default()
    };
    let mut packages = BTreeSet::new();
    for (path, text) in sources(files) {
        let index = Index::build(&Document::from_text(&text), &Syntax::default());
        packages.extend(index.packages.iter().map(|package| package.name.clone()));
        if path.ends_with(".tex") && index.class.is_some() {
            manifest.roots.push(path.clone());
            if let Some(engine) = engine::guess(&text)
                && !manifest.engines.iter().any(|known| known == engine)
            {
                manifest.engines.push(engine.into());
            }
        }
    }
    let local: HashSet<String> = files
        .iter()
        .filter_map(|(path, _)| Some(path.rsplit('/').next()?.strip_suffix(".sty")?.to_owned()))
        .collect();
    if packages.contains("minted") {
        manifest.shell_escape = "minted がコードの色分けに外部プログラムを使います".into();
        manifest.programs.push("latexminted".into());
    }
    manifest.packages = packages.into_iter().filter(|name| !local.contains(name)).collect();
    if manifest.engines.iter().any(|engine| matches!(engine.as_str(), "platex" | "uplatex")) {
        manifest.driver = Some("dvipdfmx".into());
    }
    manifest
}

/// `\ref` を包んだだけのコマンドを、参照の候補として書く。確認するまでは使わない。
fn guess_rules(files: &[(String, Vec<u8>)]) -> String {
    let mut text = String::from(
        "# 取り込みのときに、ソースから推定した規則。確認してから status を verified にする。\n",
    );
    let mut seen = BTreeSet::new();
    for (path, source) in sources(files) {
        let index = Index::build(&Document::from_text(&source), &Syntax::default());
        for definition in &index.definitions {
            let body = &source[definition.span.clone()];
            if body.contains("\\ref{#1}")
                && definition.name.chars().all(|c| c.is_ascii_alphabetic())
                && seen.insert(definition.name.clone())
            {
                text += &format!(
                    "\n[[rule]]\nid = \"reference-{0}\"\ndescription = \"\\\\{0} で参照する\"\naction = \"reference\"\ncommand = \"{0}\"\nbasis = \"inferred\"\nstatus = \"unverified\"\nsource = \"{1}\"\n",
                    definition.name,
                    path.replace(['"', '\\'], "")
                );
            }
        }
    }
    text
}

pub(crate) fn write_manifest(manifest: &Manifest) -> String {
    let mut table = Table::new();
    let mut engine = Table::new();
    let mut requires = Table::new();
    let list = |items: &[String]| toml::Value::from(items.to_vec());
    let text = |table: &mut Table, key: &str, value: &str| {
        if !value.is_empty() {
            table.insert(key.into(), value.into());
        }
    };
    table.insert("schema".into(), SCHEMA.into());
    text(&mut table, "id", &manifest.id);
    text(&mut table, "name", &manifest.name);
    text(&mut table, "version", &manifest.version);
    text(&mut table, "description", &manifest.description);
    text(&mut table, "usage", &manifest.usage);
    text(&mut table, "extends", manifest.extends.as_deref().unwrap_or(""));
    table.insert("roots".into(), list(&manifest.roots));
    table.insert("rules".into(), list(&manifest.rules));
    engine.insert("programs".into(), list(&manifest.engines));
    text(&mut engine, "driver", manifest.driver.as_deref().unwrap_or(""));
    text(&mut engine, "bibliography", manifest.bibliography.as_deref().unwrap_or(""));
    engine.insert("arguments".into(), list(&manifest.arguments));
    engine.insert("max_runs".into(), i64::from(manifest.max_runs.max(1)).into());
    text(&mut engine, "shell_escape", &manifest.shell_escape);
    let environment: Table =
        manifest.environment.iter().map(|(k, v)| (k.clone(), v.as_str().into())).collect();
    engine.insert("environment".into(), environment.into());
    requires.insert("packages".into(), list(&manifest.packages));
    requires.insert("programs".into(), list(&manifest.programs));
    table.insert("engine".into(), engine.into());
    table.insert("requires".into(), requires.into());
    toml::to_string(&table).unwrap_or_default()
}

fn guide(manifest: &Manifest) -> String {
    format!(
        "# {}\n\n## 確認できたこと\n\n## 推定したこと\n\n- 使えるエンジン：{}\n\n## 未確認のこと\n\n- 書式の決まり\n",
        manifest.name,
        if manifest.engines.is_empty() { "不明".into() } else { manifest.engines.join("、") }
    )
}

fn request() -> &'static str {
    "# 依頼\n\n\
     `original/` は TeX のテンプレートと説明資料です。これを読み、`書き方.md` の形式で次のファイルを作ってください。\n\n\
     - `answer/conversion-guide.md`：構造、独自のコマンド、書き方の決まり、PDF の作り方、普段の編集のしかた。「確認できたこと」「推定したこと」「未確認のこと」に分ける。\n\
     - `answer/rules/*.toml`：機械で読む規則。\n\
     - `answer/tests/cases.toml`：規則が正しく働くことを確かめる短い例。正しい例と間違った例の両方。\n\n\
     守ること：\n\n\
     - 資料にはっきり書いてあることだけを `basis = \"confirmed\"` とし、`source` にファイル名と場所を書く。推定は `inferred`、わからないことは `unverified`。\n\
     - `書き方.md` にない動作は使わない。コマンドやプログラムの実行は書かない。\n\
     - `original/` は変えない。\n\
     - `差分.md` があれば、前の版から変わった所と、確かめ直す規則が書いてある。\n"
}

fn schema_guide() -> String {
    format!(
        "# 規則の書き方（スキーマ {SCHEMA}）\n\n\
         ```toml\n\
         [[rule]]\n\
         id = \"caption-table\"          # パッケージの中で重ならない名前\n\
         description = \"表の題は上に置く\"\n\
         action = \"caption_position\"   # 下の一覧から選ぶ\n\
         target = \"table\"\n\
         position = \"above\"\n\
         apply = \"preview_required\"    # safe_auto / preview_required / suggest_only / unsupported\n\
         required = true               # 必須の決まりなら true\n\
         basis = \"confirmed\"           # confirmed / inferred / unverified\n\
         source = \"執筆要領.pdf 3ページ\"\n\
         tests = [\"table-caption-below\"]\n\
         [rule.when]                   # 省略できる。class / package / engine / environment\n\
         class = [\"bxjsarticle\"]\n\
         ```\n\n\
         動作と項目：\n\n\
         | action | 項目 |\n|---|---|\n\
         | heading | command, level（0〜6。section は 2） |\n\
         | reference | command, prefix |\n\
         | text_argument | command, arguments（本文として扱う引数の番号） |\n\
         | verbatim_environment | environment |\n\
         | protect_region | from, to（この文字を含む行の間を変えない） |\n\
         | punctuation | style（comma＝，． / kuten＝、。。省くと「混ぜない」） |\n\
         | caption_position | target（figure / table）, position（above / below） |\n\
         | caption_spacing | above, below（長さの名前） |\n\
         | require_section | titles |\n\
         | heading_depth | level |\n\
         | require_reference | targets（figure / table / equation） |\n\
         | code_frame | なし |\n\
         | code | backends（listings / minted）, external, page_break |\n\
         | place_float | method（near / barrier / fixed）, option, package |\n\
         | url | command, package |\n\
         | table_fixes | allowed（wrap / column_width / column_space / font_size / shrink / landscape / split）, smallest |\n\
         | forbid_command | command, replacement（代わりの命令。省ける） |\n\
         | require_command | command, inside（環境の名前。省くと、文書に1つあればよい） |\n\
         | section_order | titles（この順に並べる） |\n\
         | title_end | targets（heading / figure / table）, ban（題の終わりに書かない文字） |\n\
         | rewrite_command | command, before（前の文字。省ける）, to（before と command を to にする） |\n\
         | one_page | targets（figure / table。ページの途中で切らない） |\n\n\
         試験：\n\n\
         ```toml\n\
         [[case]]\n\
         id = \"table-caption-below\"\n\
         kind = \"diagnose\"             # source を調べ、expect の規則だけが問題になること\n\
         source = '''\\documentclass{{x}} …'''\n\
         expect = [\"caption-table\"]\n\n\
         [[case]]\n\
         id = \"to-comma\"\n\
         kind = \"convert\"              # 句読点を to にそろえ、result になること\n\
         to = \"comma\"\n\
         source = \"目的、\"\n\
         result = \"目的，\"\n\
         ```\n"
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::project::tests::Folder;
    use std::io::Write;

    const MAIN: &str = "\\documentclass[a4paper]{jarticle}\n\\usepackage{graphicx}\n\\newcommand{\\fref}[1]{図\\ref{#1}}\n\\begin{document}\n\\section{目的}\n\\end{document}\n";

    fn archive(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut writer = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
        for (name, bytes) in files {
            writer.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            writer.write_all(bytes).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    fn library(folder: &Folder) -> Library {
        Library::new(vec![folder.0.join("templates")])
    }

    #[test]
    fn imports_validates_approves_and_creates() {
        let folder = Folder::new(&[("src/main.tex", MAIN.as_bytes()), ("src/図/a.png", b"png")]);
        let library = library(&folder);
        let mut package = library.import(&folder.0.join("src"), 5).unwrap();
        assert!(package.is_draft() && !package.is_approved());
        assert_eq!(package.manifest.engines, ["platex"]);
        assert_eq!(package.manifest.packages, ["graphicx"]);
        assert_eq!(package.rules[0].id, "reference-fref");
        assert!(!package.rules[0].is_active(), "推定した規則は、確認するまで使わない");
        assert!(library.find(&package.key()).is_none(), "承認前は使えない");

        let report = package.validate(&library);
        assert!(report.passed(), "{report:?}");
        library.register(&mut package, &report, 6).unwrap();
        assert!(package.is_approved() && !package.is_draft());
        // 読み込み直すだけで使える。
        let package = library.find(&package.key()).unwrap();

        let target = folder.0.join("doc");
        let root = package.create_document(&target).unwrap();
        fs::write(&root, "変更").unwrap();
        assert!(package.changed_originals().is_empty());
        assert!(package.create_document(&target).is_err(), "同じ名前のファイルがあれば作らない");
        assert_eq!(Project::open(&target).unwrap().settings.template, Some(package.key()));
        make_writable(&folder.0);
    }

    #[test]
    fn documents_start_at_the_chosen_folder() {
        let base = |paths: &[&str]| {
            let paths: Vec<String> = paths.iter().map(|path| (*path).to_owned()).collect();
            document_base(paths.iter())
        };
        assert_eq!(base(&["main.tex", "figures/a.png"]), "");
        assert_eq!(base(&["tex/main.tex", "bib/a.bib"]), "");
        assert_eq!(base(&["a/b/main.tex", "a/b/sub/c.tex"]), "a/b/");
        let package = ["1/manifest.toml", "1/provenance.toml", "1/rules/a.toml"];
        assert_eq!(base(&[&package[..], &["1/original/main.tex"]].concat()), "1/original/");

        // アプリのテンプレートを、フォルダごと取り込んだとき。
        let folder = Folder::new(&[
            ("src/1/manifest.toml", b"x"),
            ("src/1/provenance.toml", b"x"),
            ("src/1/original/main.tex", MAIN.as_bytes()),
            ("src/1/original/sub/a.txt", b"a"),
        ]);
        let package = library(&folder).import(&folder.0.join("src"), 1).unwrap();
        assert_eq!(package.manifest.roots, ["1/original/main.tex"]);
        let target = folder.0.join("doc");
        assert_eq!(package.create_document(&target).unwrap(), target.join("main.tex"));
        assert!(target.join("sub/a.txt").is_file());
        assert!(!target.join("1").exists());
        assert_eq!(fs::read_to_string(package.original_of("main.tex")).unwrap(), MAIN);
        let project = Project::open(&target).unwrap();
        assert_eq!(project.root(), Some("main.tex"));
        assert_eq!(project.settings.template, Some(package.key()));
        make_writable(&folder.0);
    }

    /// 読み取り専用のままだと、作業フォルダを消せない。
    pub(crate) fn make_writable(folder: &Path) {
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            if entry.path().is_dir() {
                make_writable(&entry.path());
            } else {
                let mut permissions = entry.metadata().unwrap().permissions();
                #[allow(clippy::permissions_set_readonly_false)]
                permissions.set_readonly(false);
                fs::set_permissions(entry.path(), permissions).unwrap();
            }
        }
    }

    #[test]
    fn editing_rules_removes_the_approval() {
        let folder = Folder::new(&[("src/main.tex", MAIN.as_bytes())]);
        let library = library(&folder);
        let mut package = library.import(&folder.0.join("src"), 1).unwrap();
        let report = package.validate(&library);
        library.register(&mut package, &report, 2).unwrap();
        let changed = set_status(&package, "reference-fref", Status::Verified).unwrap();
        assert_eq!(changed.rules[0].status, Status::Verified);
        assert!(!changed.is_approved());
        assert!(library.find(&package.key()).is_none());
        make_writable(&folder.0);
    }

    #[test]
    fn hostile_archives_stay_inside() {
        let inner = archive(&[("main.tex", MAIN.as_bytes())]);
        let bytes = archive(&[
            ("../../evil.tex", b"x"),
            ("C:/evil.tex", b"x"),
            ("/abs.tex", b"x"),
            ("a/inner.zip", &inner),
            ("__MACOSX/._x", b"x"),
        ]);
        let folder = Folder::new(&[("t.zip", &bytes)]);
        let package = library(&folder).import(&folder.0.join("t.zip"), 1).unwrap();
        let names: Vec<_> = package.provenance.original.keys().collect();
        assert_eq!(names, ["a/inner/main.tex"]);
        assert_eq!(package.provenance.unreadable.len(), 3);
        assert!(!folder.0.parent().unwrap().join("evil.tex").exists());
        make_writable(&folder.0);
    }

    #[test]
    fn original_is_filled_by_content() {
        let folder = Folder::new(&[("src/main.tex", MAIN.as_bytes()), ("other/x.tex", b"other")]);
        let library = library(&folder);
        let package = library.import(&folder.0.join("src"), 1).unwrap();
        let bytes = archive(&[("別の場所/m.tex", MAIN.as_bytes())]);
        fs::write(folder.0.join("d.zip"), bytes).unwrap();
        make_writable(&package.folder);
        fs::remove_dir_all(package.original()).unwrap();
        let package = Package::load(&package.folder).unwrap();
        assert!(!package.has_original());
        assert!(library.fill_original(&package, &folder.0.join("other")).is_err());
        let filled = library.fill_original(&package, &folder.0.join("d.zip")).unwrap();
        assert!(filled.has_original());
        make_writable(&folder.0);
    }

    #[test]
    fn answers_are_never_trusted_as_verified() {
        let folder = Folder::new(&[
            ("src/main.tex", MAIN.as_bytes()),
            (
                "ai/answer/rules/a.toml",
                b"[[rule]]\nid = \"x\"\naction = \"code_frame\"\nbasis = \"confirmed\"\nstatus = \"verified\"\n",
            ),
            ("bad/answer/rules/a.toml", b"[[rule]\n"),
        ]);
        let library = library(&folder);
        let package = library.import(&folder.0.join("src"), 1).unwrap();
        let written = library.export_request(&package, &folder.0.join("request")).unwrap();
        assert!(written.contains(&"original/main.tex".to_owned()));
        assert!(library.import_answer(&package, &folder.0.join("bad"), 2).is_err());
        let next = library.import_answer(&package, &folder.0.join("ai"), 2).unwrap();
        assert_eq!(next.provenance.method, "ai");
        assert_eq!(next.rules[0].status, Status::Unverified);
        assert!(!next.is_approved());
        make_writable(&folder.0);
    }

    #[test]
    fn bad_manifests_are_refused() {
        for body in [
            "schema = 9\nid = \"a\"\nname = \"a\"\nversion = \"1\"",
            "schema = 1\nid = \"../a\"\nname = \"a\"\nversion = \"1\"",
            "schema = 1\nid = \"a\"\nname = \"a\"\nversion = \"1\"\nrules = [\"../x.toml\"]",
            "schema = 1\nid = \"a\"\nname = \"a\"\nversion = \"1\"\n[engine]\nprograms = [\"cmd\"]",
            "schema = 1\nid = \"a\"\nname = \"a\"\nversion = \"1\"\n[engine]\narguments = [\"-shell-escape\"]",
            "schema = 1\nid = \"a\"\nname = \"a\"\nversion = \"1\"\n[engine.environment]\nPATH = \"x\"",
        ] {
            let mut issues = Vec::new();
            assert!(parse_manifest(body, &mut issues).is_none(), "{body}");
            assert!(!issues.is_empty());
        }
    }

    #[test]
    fn failing_cases_block_the_approval() {
        let folder = Folder::new(&[("src/main.tex", MAIN.as_bytes())]);
        let library = library(&folder);
        let package = library.import(&folder.0.join("src"), 1).unwrap();
        let rule = "[[rule]]\nid = \"depth\"\naction = \"heading_depth\"\nlevel = 2\nbasis = \"confirmed\"\nstatus = \"verified\"\ntests = [\"deep\"]\n";
        fs::write(package.folder.join("rules/structure.toml"), rule).unwrap();
        let case = |expect: &str| {
            format!(
                "[[case]]\nid = \"deep\"\nkind = \"diagnose\"\nsource = '\\documentclass{{a}}\\begin{{document}}\\subsection{{x}}\\end{{document}}'\nexpect = [{expect}]\n"
            )
        };
        fs::write(package.folder.join("tests/cases.toml"), case("")).unwrap();
        let mut wrong = Package::load(&package.folder).unwrap();
        let report = wrong.validate(&library);
        assert!(!report.passed());
        assert!(library.register(&mut wrong, &report, 2).is_err());
        fs::write(package.folder.join("tests/cases.toml"), case("\"depth\"")).unwrap();
        let right = Package::load(&package.folder).unwrap();
        assert!(right.validate(&library).passed());
        make_writable(&folder.0);
    }
}
