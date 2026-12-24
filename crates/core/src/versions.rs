//! テンプレートの版どうしの違いと、規則の引き継ぎ・共通化。計算はすべて手元で行う。
//!
//! どの操作も新しい版を確認待ちとして作り、前からある版には触れない。

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::Path;

use toml::{Table, Value};

use crate::document::Document;
use crate::index::{Index, Syntax};
use crate::project::write_whole;
use crate::rules::{Action, Rule, Status};
use crate::template::{
    CARRIED_CASES, CARRIED_RULES, DRAFTS, Event, Library, Manifest, Package, Provenance,
    copy_folder, read_text, sources, store_original, write_manifest,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Added,
    Removed,
    Changed,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Added => "追加",
            Self::Removed => "削除",
            Self::Changed => "変更",
        }
    }
}

pub type Changes = Vec<(Kind, String)>;

/// 旧版の試験を、旧版と新版の規則で動かした結果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trial {
    pub id: String,
    pub old: Option<String>,
    pub new: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Difference {
    /// 見出しと、その中の違い。違いのないものは入れない。
    pub groups: Vec<(&'static str, Changes)>,
    /// 引き継げる候補の、規則の ID。
    pub carry: Vec<String>,
    /// 確かめ直す規則の ID と、その理由。
    pub recheck: Vec<(String, String)>,
    pub trials: Vec<Trial>,
    /// 原本がなく、中身を比べられなかった。
    pub partial: bool,
}

/// 原本から読み取った、比べるもの。
#[derive(Default)]
struct Contents {
    /// 先頭の共通のフォルダを除いた名前と、中身のハッシュ。
    files: BTreeMap<String, String>,
    commands: BTreeMap<String, String>,
    environments: BTreeMap<String, String>,
    packages: BTreeMap<String, String>,
    classes: BTreeMap<String, String>,
}

/// すべてのファイルに共通する、先頭のフォルダの長さ。
fn common_folder<'a>(mut names: impl Iterator<Item = &'a String>) -> usize {
    let Some(first) = names.next() else { return 0 };
    let mut length = first.rfind('/').map_or(0, |at| at + 1);
    for name in names {
        while !name.starts_with(&first[..length]) {
            length = first[..length - 1].rfind('/').map_or(0, |at| at + 1);
        }
    }
    length
}

fn contents(package: &Package) -> Contents {
    let mut found = Contents::default();
    let original = &package.provenance.original;
    let skip = common_folder(original.keys());
    let mut files = Vec::new();
    for (path, hash) in original {
        found.files.insert(path[skip..].to_owned(), hash.clone());
        if let Ok(bytes) = fs::read(package.original().join(path)) {
            files.push((path.clone(), bytes));
        }
    }
    let plain = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    for (_, text) in sources(&files) {
        let index = Index::build(&Document::from_text(&text), &Syntax::default());
        for named in &index.definitions {
            let list = if named.command.contains("environment") {
                &mut found.environments
            } else {
                &mut found.commands
            };
            // 2つの実験のために同じ命令を定義し直すことがあるので、つなげて比べる。
            let whole = list.entry(named.name.clone()).or_default();
            whole.push_str(&plain(&text[named.span.clone()]));
        }
        for named in &index.packages {
            found.packages.insert(named.name.clone(), plain(&text[named.span.clone()]));
        }
        if let Some(class) = &index.class
            && let Some(name) = class.required(0)
        {
            let name = text[name.span.clone()].trim().to_owned();
            found.classes.insert(name, plain(&text[class.span.clone()]));
        }
    }
    found
}

fn changes(old: &BTreeMap<String, String>, new: &BTreeMap<String, String>) -> Changes {
    let names: BTreeSet<&String> = old.keys().chain(new.keys()).collect();
    names
        .into_iter()
        .filter_map(|name| {
            let kind = match (old.get(name), new.get(name)) {
                (None, _) => Kind::Added,
                (_, None) => Kind::Removed,
                (Some(a), Some(b)) if a != b => Kind::Changed,
                _ => return None,
            };
            Some((kind, name.clone()))
        })
        .collect()
}

/// 組み方の設定。
fn build(manifest: &Manifest, classes: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut found = BTreeMap::from([
        ("エンジン".to_owned(), manifest.engines.join("、")),
        ("起動引数".to_owned(), manifest.arguments.join(" ")),
        ("PDF への変換".to_owned(), manifest.driver.clone().unwrap_or_default()),
        ("文献の処理".to_owned(), manifest.bibliography.clone().unwrap_or_default()),
        ("外部プログラム".to_owned(), manifest.shell_escape.clone()),
    ]);
    found.retain(|_, value| !value.is_empty());
    found.extend(classes.iter().map(|(name, text)| (format!("文書クラス {name}"), text.clone())));
    found
}

/// 書いてある内容が同じ規則か。由来と、確かめ具合は問わない。
fn is_same(a: &Rule, b: &Rule) -> bool {
    a.id == b.id
        && a.action == b.action
        && a.apply == b.apply
        && a.required == b.required
        && a.when == b.when
        && a.except == b.except
}

/// 規則が頼っている、原本で定義する命令。
fn command_of(action: &Action) -> Option<&str> {
    match action {
        Action::Heading { command, .. }
        | Action::Reference { command, .. }
        | Action::TextArgument { command, .. }
        | Action::Url { command, .. }
        | Action::RewriteCommand { to: command, .. } => Some(command),
        Action::ForbidCommand { replacement, .. } => replacement.as_deref(),
        _ => None,
    }
}

/// 確かめ直す理由。なければ、引き継げる。
fn doubt(rule: &Rule, old: &Contents, new: &Contents) -> Option<String> {
    let mut known = false;
    for (path, hash) in &old.files {
        let name = path.rsplit('/').next().unwrap_or(path);
        if !rule.source.contains(name) {
            continue;
        }
        known = true;
        match new.files.get(path) {
            None => return Some(format!("根拠の「{name}」がなくなりました")),
            Some(other) if other != hash => {
                return Some(format!("根拠の「{name}」が変わりました"));
            }
            _ => {}
        }
    }
    if let Some(command) = command_of(&rule.action)
        && let Some(before) = old.commands.get(command)
        && new.commands.get(command) != Some(before)
    {
        return Some(format!("\\{command} の定義が変わりました"));
    }
    (!known).then(|| "根拠のファイルがわかりません".to_owned())
}

pub fn compare(library: &Library, old: &Package, new: &Package) -> Difference {
    let (a, b) = (contents(old), contents(new));
    let rules = |package: &Package| -> BTreeMap<String, String> {
        let describe = |rule: &Rule| {
            let Rule { action, apply, required, when, except, .. } = rule;
            format!("{action:?} {apply:?} {required} {when:?} {except:?}")
        };
        package.rules.iter().map(|rule| (rule.id.clone(), describe(rule))).collect()
    };
    let mut groups = vec![
        ("ファイル", changes(&a.files, &b.files)),
        ("命令", changes(&a.commands, &b.commands)),
        ("環境", changes(&a.environments, &b.environments)),
        ("パッケージ", changes(&a.packages, &b.packages)),
        ("組み方", changes(&build(&old.manifest, &a.classes), &build(&new.manifest, &b.classes))),
        ("決まり", changes(&rules(old), &rules(new))),
    ];
    groups.retain(|(_, changes)| !changes.is_empty());
    let mut difference = Difference {
        groups,
        partial: !(old.has_original() && new.has_original()),
        ..Difference::default()
    };
    for rule in old.rules.iter().filter(|rule| rule.is_active()) {
        if new.rules.iter().any(|known| is_same(known, rule)) {
            continue;
        }
        // 中身を比べられないときは、変わっていないと言えない。
        let reason = if difference.partial {
            Some("原本がないため、比べられません".to_owned())
        } else {
            doubt(rule, &a, &b)
        };
        match reason {
            Some(reason) => difference.recheck.push((rule.id.clone(), reason)),
            None => difference.carry.push(rule.id.clone()),
        }
    }
    let before = old.run_cases(old, &library.profile(old));
    let after = old.run_cases(new, &library.profile(new));
    difference.trials = before
        .into_iter()
        .zip(after)
        .map(|(a, b)| Trial { id: a.id, old: a.failure, new: b.failure })
        .collect();
    difference
}

/// 規則と試験を、書いてあるとおりの表で読む。
fn tables(path: &Path, key: &str) -> io::Result<Vec<Table>> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let mut table: Table = read_text(path)?.parse().map_err(io::Error::other)?;
    let list = match table.remove(key) {
        Some(Value::Array(list)) => list,
        _ => Vec::new(),
    };
    Ok(list.into_iter().filter_map(|value| value.as_table().cloned()).collect())
}

fn write_tables(path: &Path, key: &str, list: Vec<Table>) -> io::Result<()> {
    let list = list.into_iter().map(Value::Table).collect();
    let table = Table::from_iter([(key.to_owned(), Value::Array(list))]);
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    write_whole(path, toml::to_string(&table).map_err(io::Error::other)?.as_bytes())
}

fn id_of(table: &Table) -> &str {
    table.get("id").and_then(Value::as_str).unwrap_or_default()
}

fn rule_tables(package: &Package) -> io::Result<Vec<Table>> {
    let mut found = Vec::new();
    for file in &package.manifest.rules {
        found.extend(tables(&package.folder.join(file), "rule")?);
    }
    Ok(found)
}

fn case_tables(package: &Package) -> io::Result<Vec<Table>> {
    let mut found = tables(&package.folder.join("tests/cases.toml"), "case")?;
    found.extend(tables(&package.folder.join(CARRIED_CASES), "case")?);
    Ok(found)
}

fn texts(table: &Table, key: &str) -> Vec<String> {
    let list = table.get(key).and_then(Value::as_array).into_iter().flatten();
    list.filter_map(Value::as_str).map(str::to_owned).collect()
}

/// 旧版の規則のうち `ids` と、その試験を、確認待ちの新版へ写す。どれも未確認に戻す。
pub fn carry(old: &Package, new: &Package, ids: &[String], time: u64) -> io::Result<Package> {
    if !new.is_draft() {
        return Err(io::Error::other("引き継ぐ先は、確認待ちの版だけです"));
    }
    // 比べた後に、答えの取り込みや承認で変わっていることがある。
    if !new.folder.join("manifest.toml").is_file() {
        return Err(io::Error::other("この版は、もう確認待ちではありません"));
    }
    let new = &Package::load(&new.folder)?;
    let known: Vec<&str> = new.rules.iter().map(|rule| rule.id.as_str()).collect();
    let mut rules = tables(&new.folder.join(CARRIED_RULES), "rule")?;
    let mut wanted: BTreeSet<String> = BTreeSet::new();
    let count = rules.len();
    for mut rule in rule_tables(old)? {
        let id = id_of(&rule).to_owned();
        if ids.contains(&id) && !known.contains(&id.as_str()) {
            rule.insert("status".into(), Status::Unverified.name().into());
            wanted.extend(texts(&rule, "tests"));
            rules.push(rule);
        }
    }
    if rules.len() == count {
        return Err(io::Error::other("引き継ぐ決まりがありません"));
    }
    let present: Vec<String> =
        case_tables(new)?.iter().map(|case| id_of(case).to_owned()).collect();
    let mut cases = tables(&new.folder.join(CARRIED_CASES), "case")?;
    cases.extend(case_tables(old)?.into_iter().filter(|case| {
        wanted.contains(id_of(case)) && !present.iter().any(|known| known == id_of(case))
    }));
    write_tables(&new.folder.join(CARRIED_RULES), "rule", rules)?;
    write_tables(&new.folder.join(CARRIED_CASES), "case", cases)?;
    let mut manifest = new.manifest.clone();
    if !manifest.rules.iter().any(|file| file == CARRIED_RULES) {
        manifest.rules.push(CARRIED_RULES.into());
    }
    write_whole(&new.folder.join("manifest.toml"), write_manifest(&manifest).as_bytes())?;
    let mut next = Package::load(&new.folder)?;
    next.provenance.approval = None;
    next.provenance
        .history
        .push(Event { time, what: format!("{} の決まりを引き継ぎ", old.key()) });
    next.save_provenance()?;
    Package::load(&new.folder)
}

/// 答えに同じ ID の規則や試験があれば、引き継いだほうを外す。
pub(crate) fn settle_carried(folder: &Path, answered: &[String]) -> io::Result<bool> {
    let mut rules = tables(&folder.join(CARRIED_RULES), "rule")?;
    rules.retain(|rule| !answered.iter().any(|id| id == id_of(rule)));
    let answers = tables(&folder.join("tests/cases.toml"), "case")?;
    let mut cases = tables(&folder.join(CARRIED_CASES), "case")?;
    cases.retain(|case| !answers.iter().any(|known| id_of(known) == id_of(case)));
    let left = !rules.is_empty();
    if folder.join(CARRIED_RULES).exists() {
        write_tables(&folder.join(CARRIED_RULES), "rule", rules)?;
        write_tables(&folder.join(CARRIED_CASES), "case", cases)?;
    }
    Ok(left)
}

/// AI への依頼に添える、違いと、確かめ直す規則。
pub fn describe(old: &Package, difference: &Difference) -> io::Result<String> {
    let mut text = format!("# {} からの違い\n", old.key());
    for (name, changes) in &difference.groups {
        let _ = write!(text, "\n## {name}\n\n");
        for (kind, what) in changes {
            let _ = writeln!(text, "- {}：`{what}`", kind.name());
        }
    }
    let failed: Vec<_> = difference.trials.iter().filter(|trial| trial.old != trial.new).collect();
    if !failed.is_empty() {
        text += "\n## 結果の変わった試験\n\n";
        for trial in failed {
            let result = trial.new.as_deref().unwrap_or("通る");
            let _ = writeln!(text, "- `{}`：{result}", trial.id);
        }
    }
    if !difference.recheck.is_empty() {
        text += "\n## 確かめ直す規則\n\n次の規則が新しい資料でも正しいか確かめ、正しいものだけを `answer/rules/` に書いてください。\n\n";
        for (id, reason) in &difference.recheck {
            let _ = writeln!(text, "- `{id}`：{reason}");
        }
        let mut rules = rule_tables(old)?;
        rules.retain(|rule| difference.recheck.iter().any(|(id, _)| id == id_of(rule)));
        let rules = rules.into_iter().map(Value::Table).collect();
        let table = Table::from_iter([("rule".to_owned(), Value::Array(rules))]);
        let table = toml::to_string(&table).map_err(io::Error::other)?;
        let _ = write!(text, "\n```toml\n{table}```\n");
    }
    Ok(text)
}

impl Library {
    /// まだ使っていない、いちばん小さい番号の版。
    fn next_version(&self, id: &str) -> String {
        let used = |version: &String| {
            self.folders.iter().any(|folder| {
                [folder.clone(), folder.join(DRAFTS)]
                    .iter()
                    .any(|base| base.join(id).join(version).exists())
            })
        };
        let mut versions = (1_u32..).map(|number| number.to_string());
        versions.find(|version| !used(version)).unwrap_or_default()
    }

    /// 選んだテンプレートのすべてにある規則を取り出し、共通のテンプレートの案を作る。
    pub fn common(&self, packages: &[Package], time: u64) -> io::Result<Package> {
        let refuse = |text: String| Err(io::Error::other(text));
        let [first, others @ ..] = packages else {
            return refuse("テンプレートを選んでください".into());
        };
        if others.is_empty() {
            return refuse("2つ以上選んでください".into());
        }
        for package in packages {
            let name = &package.manifest.name;
            if !package.is_approved() {
                return refuse(format!("「{name}」は、まだ承認されていません"));
            }
            if package.manifest.extends.is_some() {
                return refuse(format!("「{name}」は、すでにほかのテンプレートを継承しています"));
            }
        }
        // 組み方は継承する側が持つので、共通のエンジンがなくてもよい。
        let mut engines = first.manifest.engines.clone();
        engines.retain(|e| others.iter().all(|other| other.manifest.engines.contains(e)));
        // 同じ規則が、どれにもあるか。いちばん控えめな根拠を残す。
        let mut shared: HashMap<&str, &Rule> = HashMap::new();
        for rule in first.rules.iter().filter(|rule| rule.is_active()) {
            let same = others.iter().map(|other| {
                other.rules.iter().find(|known| known.is_active() && is_same(known, rule))
            });
            if let Some(same) = same.collect::<Option<Vec<_>>>() {
                let weakest = same.into_iter().chain([rule]).max_by_key(|rule| rule.basis);
                shared.insert(&rule.id, weakest.unwrap_or(rule));
            }
        }
        // 必要な規則が外れたものは、いっしょに外す。
        loop {
            let ids: BTreeSet<&str> = shared.keys().copied().collect();
            let count = shared.len();
            shared.retain(|_, rule| rule.needs.iter().all(|need| ids.contains(need.as_str())));
            if shared.len() == count {
                break;
            }
        }
        if shared.is_empty() {
            return refuse("同じ決まりがありません".into());
        }
        let mut cases = case_tables(first)?;
        let mut rules = rule_tables(first)?;
        rules.retain(|rule| shared.contains_key(id_of(rule)));
        let wanted: BTreeSet<String> = rules.iter().flat_map(|rule| texts(rule, "tests")).collect();
        cases.retain(|case| {
            wanted.contains(id_of(case))
                && texts(case, "expect").iter().all(|id| shared.contains_key(id.as_str()))
        });
        for rule in &mut rules {
            let known = shared[id_of(rule)];
            let mut tests = texts(rule, "tests");
            tests.retain(|test| cases.iter().any(|case| id_of(case) == test));
            rule.insert("tests".into(), tests.into());
            rule.insert("basis".into(), known.basis.name().into());
            rule.insert("source".into(), known.source.as_str().into());
        }
        let id = "common";
        let names: Vec<&str> = packages.iter().map(|p| p.manifest.name.as_str()).collect();
        let manifest = Manifest {
            id: id.into(),
            name: "共通の決まり".into(),
            version: self.next_version(id),
            description: format!("{}に共通する決まり。", names.join("、")),
            rules: vec!["rules/common.toml".into()],
            driver: first.manifest.driver.clone().filter(|driver| {
                others.iter().all(|other| other.manifest.driver.as_ref() == Some(driver))
            }),
            engines,
            max_runs: packages.iter().map(|p| p.manifest.max_runs).max().unwrap_or(4),
            ..Manifest::default()
        };
        let base = self.folders.first().ok_or_else(|| io::Error::other("置き場所がありません"))?;
        let folder = base.join(DRAFTS).join(id).join(&manifest.version);
        write_tables(&folder.join("rules/common.toml"), "rule", rules)?;
        write_tables(&folder.join("tests/cases.toml"), "case", cases)?;
        write_whole(&folder.join("manifest.toml"), write_manifest(&manifest).as_bytes())?;
        let guide = format!("# {}\n\n{}\n", manifest.name, manifest.description);
        write_whole(&folder.join("conversion-guide.md"), guide.as_bytes())?;
        let provenance = Provenance {
            created: time,
            method: "common".into(),
            sources: packages.iter().map(Package::key).collect(),
            history: vec![Event { time, what: "共通の決まりを取り出し".into() }],
            ..Provenance::default()
        };
        let text = toml::to_string(&provenance).map_err(io::Error::other)?;
        write_whole(&folder.join("provenance.toml"), text.as_bytes())?;
        Package::load(&folder)
    }

    /// `parent` を継承する新しい版を、確認待ちとして作る。継承元と同じ規則は外す。
    pub fn inherit(&self, package: &Package, parent: &Package, time: u64) -> io::Result<Package> {
        if !parent.is_approved() || parent.is_draft() {
            return Err(io::Error::other("継承元が、まだ承認されていません"));
        }
        let base = self.folders.first().ok_or_else(|| io::Error::other("置き場所がありません"))?;
        let mut manifest = package.manifest.clone();
        manifest.version = self.next_version(&manifest.id);
        manifest.extends = Some(parent.key());
        let folder = base.join(DRAFTS).join(&manifest.id).join(&manifest.version);
        copy_folder(&package.folder, &folder)?;
        // 写しは書けるようになっているので、原本だけ読み取り専用に戻す。
        for path in package.provenance.original.keys() {
            let to = folder.join("original");
            if let Ok(bytes) = fs::read(to.join(path)) {
                fs::remove_file(to.join(path))?;
                store_original(&to, path, &bytes)?;
            }
        }
        let shared = |table: &Table| {
            let rule = package.rules.iter().find(|rule| rule.id == id_of(table));
            rule.is_some_and(|rule| parent.rules.iter().any(|known| is_same(known, rule)))
        };
        let mut kept = Vec::new();
        for file in &package.manifest.rules {
            let path = folder.join(file);
            let mut rules = tables(&path, "rule")?;
            let count = rules.len();
            rules.retain(|rule| !shared(rule));
            if rules.is_empty() {
                fs::remove_file(&path)?;
                continue;
            }
            if rules.len() < count {
                write_tables(&path, "rule", rules)?;
            }
            kept.push(file.clone());
        }
        manifest.rules = kept;
        write_whole(&folder.join("manifest.toml"), write_manifest(&manifest).as_bytes())?;
        let mut next = Package::load(&folder)?;
        next.provenance.approval = None;
        next.provenance.history.push(Event { time, what: format!("{} を継承", parent.key()) });
        next.save_provenance()?;
        Package::load(&folder)
    }

    /// 継承元が、承認したときから変わった。試験をやり直して、承認し直す。
    pub fn is_outdated(&self, package: &Package) -> bool {
        package.manifest.extends.is_some()
            && package.is_approved()
            && package.provenance.approval.as_ref().map(|approval| approval.base.as_str())
                != Some(self.base_digest(package).as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::tests::Folder;
    use crate::template::set_status;
    use crate::template::tests::make_writable;

    const STYLE: &str = "\\newcommand{\\fref}[1]{図\\ref{#1}}\n\\newenvironment{memo}{}{}\n";
    const MAIN: &str = "\\documentclass{jarticle}\n\\usepackage{style}\n\\usepackage{graphicx}\n\\begin{document}\n\\end{document}\n";

    fn rule(id: &str, body: &str, source: &str) -> String {
        format!(
            "[[rule]]\nid = \"{id}\"\n{body}\nbasis = \"confirmed\"\nstatus = \"verified\"\nsource = \"{source}\"\n"
        )
    }

    fn case(id: &str, body: &str, expect: &str) -> String {
        format!(
            "[[case]]\nid = \"{id}\"\nkind = \"diagnose\"\nsource = '\\documentclass{{a}}\\begin{{document}}{body}\\end{{document}}'\nexpect = [{expect}]\n"
        )
    }

    /// 規則と試験を書き、承認まで済ませる。
    fn register(library: &Library, source: &Path, rules: &str, cases: &str) -> Package {
        let mut package = library.import(source, 1).unwrap();
        fs::write(package.folder.join("rules/structure.toml"), rules).unwrap();
        fs::write(package.folder.join("tests/cases.toml"), cases).unwrap();
        package = Package::load(&package.folder).unwrap();
        let report = package.validate(library);
        assert!(report.passed(), "{report:?}");
        library.register(&mut package, &report, 2).unwrap();
        package
    }

    const DEPTH: &str = "action = \"heading_depth\"\nlevel = 2\ntests = [\"deep\"]";
    const FRAME: &str = "action = \"code_frame\"";
    const FREF: &str = "action = \"reference\"\ncommand = \"fref\"";

    #[test]
    fn versions_are_compared_and_rules_are_carried() {
        let changed = STYLE.replace("図", "Fig.").replace("memo", "note");
        let folder = Folder::new(&[
            ("a/kit/main.tex", MAIN.as_bytes()),
            ("a/kit/style.sty", STYLE.as_bytes()),
            ("a/kit/old.txt", b"x"),
            ("b/2026/kit/main.tex", MAIN.as_bytes()),
            ("b/2026/kit/style.sty", changed.as_bytes()),
        ]);
        let library = Library::new(vec![folder.0.join("templates")]);
        let rules = rule("depth", DEPTH, "main.tex 3行目")
            + &rule("fref", FREF, "main.tex の例")
            + &rule("frame", FRAME, "style.sty")
            + &rule("lost", "action = \"code\"", "old.txt")
            + &rule("paper", "action = \"caption_spacing\"\nabove = \"a\"\nbelow = \"b\"", "要領");
        let cases = case("deep", "\\subsection{x}", "\"depth\"");
        let old = register(&library, &folder.0.join("a"), &rules, &cases);
        let new = library.import(&folder.0.join("b"), 3).unwrap();

        let found = compare(&library, &old, &new);
        let group = |name: &str| {
            let group = found.groups.iter().find(|(known, _)| *known == name);
            group.map(|(_, changes)| changes.clone()).unwrap_or_default()
        };
        assert!(!found.partial);
        // 先頭のフォルダの名前が違っても、同じファイルとして比べる。
        assert_eq!(
            group("ファイル"),
            [(Kind::Removed, "old.txt".into()), (Kind::Changed, "style.sty".into())]
        );
        assert_eq!(group("命令"), [(Kind::Changed, "fref".into())]);
        assert_eq!(group("環境"), [(Kind::Removed, "memo".into()), (Kind::Added, "note".into())]);
        assert!(group("パッケージ").is_empty() && group("組み方").is_empty());
        assert_eq!(found.carry, ["depth"]);
        let doubts: Vec<_> = found.recheck.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(doubts, ["fref", "frame", "lost", "paper"]);
        assert_eq!(found.trials[0].old, None);
        assert!(found.trials[0].new.is_some(), "新版には、まだ規則がない");

        // 引き継いだ規則は、確かめるまで使わない。
        let next = carry(&old, &new, &found.carry, 4).unwrap();
        let depth = next.rules.iter().find(|rule| rule.id == "depth").unwrap();
        assert_eq!(depth.status, Status::Unverified);
        assert!(!next.validate(&library).passed(), "使わないままなら、試験に通らない");
        let next = set_status(&next, "depth", Status::Verified).unwrap();
        assert!(next.validate(&library).passed());
        assert!(compare(&library, &old, &next).carry.is_empty());
        assert!(library.find(&next.key()).is_none(), "承認するまで、旧版を使い続ける");
        assert!(library.find(&old.key()).is_some());
        assert!(carry(&next, &old, &found.carry, 4).is_err(), "登録済みの版には触れない");

        // 違いを添えて書き出し、答えを取り込んでも、引き継いだ規則は残る。
        let request = folder.0.join("request");
        let written = library.export_difference(&old, &next, &request).unwrap();
        assert!(written.contains(&"差分.md".to_owned()));
        let text = fs::read_to_string(request.join("差分.md")).unwrap();
        assert!(text.contains("変更：`style.sty`") && text.contains("id = \"fref\""), "{text}");
        assert!(!text.contains("id = \"depth\""), "引き継げる規則は、確かめ直さない");
        fs::write(request.join("answer/rules/new.toml"), rule("frame", FRAME, "style.sty"))
            .unwrap();
        let answered = library.import_answer(&next, &request, 5).unwrap();
        let ids: Vec<_> = answered.rules.iter().map(|rule| rule.id.as_str()).collect();
        assert_eq!(ids, ["frame", "depth"]);
        assert!(!answered.has_errors(), "{:?}", answered.issues);

        // 比べたときの古い内容を渡しても、後から取り込んだ答えを消さない。
        let again = carry(&old, &next, &["paper".to_owned()], 6).unwrap();
        let ids: Vec<_> = again.rules.iter().map(|rule| rule.id.as_str()).collect();
        assert_eq!(ids, ["frame", "depth", "paper"]);
        assert!(carry(&old, &new, &["frame".to_owned()], 6).is_err(), "同じ規則を重ねない");
        // 承認して移した後に、確認待ちの版を作り直さない。
        let moved = folder.0.join("moved");
        fs::rename(&next.folder, &moved).unwrap();
        assert!(carry(&old, &next, &["lost".to_owned()], 7).is_err());
        assert!(!next.folder.exists());
        make_writable(&folder.0);
    }

    #[test]
    fn without_the_originals_nothing_is_carried() {
        let folder = Folder::new(&[("a/main.tex", MAIN.as_bytes())]);
        let library = Library::new(vec![folder.0.join("templates")]);
        let rules = rule("frame", FRAME, "main.tex");
        let old = register(&library, &folder.0.join("a"), &rules, "");
        let new = library.import(&folder.0.join("a"), 3).unwrap();
        assert_eq!(compare(&library, &old, &new).carry, ["frame"]);
        make_writable(&old.folder);
        fs::remove_dir_all(old.original()).unwrap();
        let found = compare(&library, &old, &new);
        assert!(found.partial && found.carry.is_empty());
        assert_eq!(found.recheck.len(), 1);
        make_writable(&folder.0);
    }

    #[test]
    fn shared_rules_move_to_a_common_parent() {
        let folder =
            Folder::new(&[("a/main.tex", MAIN.as_bytes()), ("b/main.tex", MAIN.as_bytes())]);
        let library = Library::new(vec![folder.0.join("templates")]);
        let cases = case("deep", "\\subsection{x}", "\"depth\"");
        let mine = rule("frame", FRAME, "a") + &rule("fref", FREF, "a");
        let a =
            register(&library, &folder.0.join("a"), &(rule("depth", DEPTH, "a") + &mine), &cases);
        let other = FREF.replace("fref", "figref");
        let b = register(
            &library,
            &folder.0.join("b"),
            &(rule("depth", DEPTH, "b") + &rule("fref", &other, "b")),
            &cases,
        );
        assert!(library.common(std::slice::from_ref(&a), 3).is_err());
        let mut common = library.common(&[a.clone(), b.clone()], 3).unwrap();
        let ids: Vec<_> = common.rules.iter().map(|rule| rule.id.as_str()).collect();
        assert_eq!(ids, ["depth"], "中身の違う規則は、共通にしない");
        assert!(library.inherit(&a, &common, 4).is_err(), "承認するまで、継承できない");
        let report = common.validate(&library);
        assert!(report.passed(), "{report:?}");
        assert_eq!(report.cases.len(), 1);
        library.register(&mut common, &report, 4).unwrap();

        let mut next = library.inherit(&a, &common, 5).unwrap();
        assert_eq!((next.manifest.version.as_str(), next.is_draft()), ("2", true));
        assert_eq!(next.manifest.extends, Some(common.key()));
        assert_eq!(next.rules.len(), 2);
        assert!(next.has_original() && next.changed_originals().is_empty());
        let profile = library.profile(&next);
        let from: Vec<_> = profile.rules.iter().map(|rule| rule.package.as_str()).collect();
        assert_eq!(from, ["common@1", "a@2", "a@2"]);
        let report = next.validate(&library);
        assert!(report.passed(), "{report:?}");
        library.register(&mut next, &report, 6).unwrap();
        // 前の版は、そのまま使える。
        let kept = library.find("a@1").unwrap();
        assert_eq!((kept.rules.len(), kept.manifest.extends), (3, None));

        // 継承元が変わったら、試験のやり直しを示す。
        assert!(!library.is_outdated(&next));
        let mut edited = set_status(&common, "depth", Status::Partial).unwrap();
        assert!(library.is_outdated(&next), "継承元の承認が外れた");
        let report = edited.validate(&library);
        edited.approve(&report, 7).unwrap();
        assert!(library.is_outdated(&next));
        let report = next.validate(&library);
        next.approve(&report, 8).unwrap();
        assert!(!library.is_outdated(&next));
        make_writable(&folder.0);
    }

    #[test]
    fn overridden_rules_are_remembered() {
        let folder = Folder::new(&[("a/main.tex", MAIN.as_bytes())]);
        let library = Library::new(vec![folder.0.join("templates")]);
        let parent = register(
            &library,
            &folder.0.join("a"),
            &rule("depth", DEPTH, "a"),
            &case("deep", "\\subsection{x}", "\"depth\""),
        );
        let child = library.inherit(&parent, &parent, 3).unwrap();
        assert!(child.rules.is_empty());
        let own = rule("own", "action = \"heading_depth\"\nlevel = 3", "a");
        fs::write(child.folder.join("rules/own.toml"), own).unwrap();
        let mut manifest = child.manifest.clone();
        manifest.rules = vec!["rules/own.toml".into()];
        fs::write(child.folder.join("manifest.toml"), write_manifest(&manifest)).unwrap();
        let child = Package::load(&child.folder).unwrap();
        let profile = library.profile(&child);
        assert_eq!(profile.rules.len(), 1);
        let (lower, upper) = &profile.replaced[0];
        assert_eq!((lower.id.as_str(), upper.package.as_str()), ("own", "a@1"));
        make_writable(&folder.0);
    }
}
