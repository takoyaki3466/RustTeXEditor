//! 見つかった問題。静的な検査・コンパイル・テンプレートの規則を、由来を分けて同じ形にする。

use std::collections::{BTreeMap, HashMap};

use crate::chart;
use crate::explain::explain;
use crate::index::{Environment, Index, Problem, Span, is_code, is_tabular};
use crate::lexer::Kind;
use crate::project::{AssetKind, Project, RelationKind, is_bibliography, is_style};
use crate::rules::{Action, Facts, Position, Profile, Rule, Severity};
use crate::texlog::{Message, Topic};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Origin {
    Static,
    /// 何回目のコンパイルか。
    Compile(u64),
    /// テンプレート（`id@版`）
    Template(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Diagnostic {
    /// 検査の名前、または規則の ID。
    pub rule: String,
    pub severity: Severity,
    pub origin: Origin,
    /// 推定なら偽。画面では「可能性があります」と書く。
    pub certain: bool,
    pub message: String,
    pub detail: String,
    pub file: Option<String>,
    pub span: Option<Span>,
    /// 0 から数えた行。位置がわからなければ `None`。
    pub line: Option<usize>,
    /// TeX の記録の、元の行（0 から）。
    pub log_line: Option<usize>,
}

/// 文書のようす。規則の条件に使う。
pub fn facts(project: &Project, engine: Option<&str>) -> Facts {
    let mut facts = Facts { engine: engine.map(str::to_owned), ..Facts::default() };
    for path in project.reachable().into_iter().chain(project.styles()) {
        let (Some(index), Some(document)) = (project.index(&path), project.document(&path)) else {
            continue;
        };
        if let Some(class) = index.class.as_ref().and_then(|class| class.required(0)) {
            facts.class = Some(document.text()[class.span.clone()].trim().to_owned());
        }
        facts.packages.extend(index.packages.iter().map(|package| package.name.clone()));
    }
    facts
}

struct Check<'a> {
    project: &'a Project,
    found: Vec<Diagnostic>,
}

impl Check<'_> {
    fn add(
        &mut self,
        rule: &str,
        severity: Severity,
        place: Option<(&str, Span)>,
        message: impl Into<String>,
    ) -> &mut Diagnostic {
        let line = place
            .as_ref()
            .and_then(|(file, span)| Some(self.project.document(file)?.line_of(span.start)));
        let (file, span) = place.map(|(file, span)| (file.to_owned(), span)).unzip();
        self.found.push(Diagnostic {
            rule: rule.to_owned(),
            severity,
            origin: Origin::Static,
            certain: true,
            message: message.into(),
            detail: String::new(),
            file,
            span,
            line,
            log_line: None,
        });
        self.found.last_mut().expect("いま入れたばかり")
    }

    fn rule(
        &mut self,
        rule: &Rule,
        place: Option<(&str, Span)>,
        message: impl Into<String>,
    ) -> &mut Diagnostic {
        let origin = Origin::Template(rule.package.clone());
        let detail = rule.description.clone();
        let severity = if rule.required { Severity::Error } else { Severity::Warning };
        let found = self.add(&rule.id, severity, place, message);
        found.origin = origin;
        found.detail = detail;
        found
    }
}

/// コンパイルせずにわかる問題。
pub fn check(project: &Project, profile: &Profile, facts: &Facts) -> Vec<Diagnostic> {
    let mut check = Check { project, found: Vec::new() };
    let mut paths = project.reachable();
    let rooted = !paths.is_empty();
    if !rooted {
        paths = project
            .files
            .keys()
            .filter(|path| !is_style(path) && !is_bibliography(path))
            .cloned()
            .collect();
    }
    for path in &paths {
        syntax(&mut check, path);
        files(&mut check, path);
        wide_tables(&mut check, path);
    }
    labels(&mut check, &paths, rooted);
    if rooted {
        unused(&mut check, &paths);
    }
    template(&mut check, &paths, profile, facts);
    let order: HashMap<&String, usize> = paths.iter().enumerate().map(|(n, p)| (p, n)).collect();
    check.found.sort_by_key(|found| {
        (
            found.severity as u8,
            found.file.as_ref().and_then(|file| order.get(file).copied()).unwrap_or(usize::MAX),
            found.line.unwrap_or(usize::MAX),
        )
    });
    check.found
}

fn syntax(check: &mut Check<'_>, path: &str) {
    let Some(index) = check.project.index(path) else { return };
    for problem in &index.problems {
        let (rule, span, message) = match problem {
            Problem::UnclosedBrace(span) => ("brace", span, "「{」が閉じていません".to_owned()),
            Problem::ExtraBrace(span) => ("brace", span, "「}」が余分です".to_owned()),
            Problem::UnclosedEnvironment { name, span } => {
                ("environment", span, format!("{name} に対応する \\end がありません"))
            }
            Problem::ExtraEnd { name, span } => {
                ("environment", span, format!("{name} に対応する \\begin がありません"))
            }
            Problem::UnclosedMath(span) => ("math", span, "数式が閉じていません".to_owned()),
        };
        check.add(rule, Severity::Error, Some((path, span.clone())), message);
    }
}

/// 本文の幅に入る、半角の文字数の目安（A4 で 10〜10.5 pt）。
const LINE_WIDTH: usize = 94;

/// 折り返さない列だけの表で、文字数から見て幅が足りないもの。
fn wide_tables(check: &mut Check<'_>, path: &str) {
    let (Some(index), Some(document)) = (check.project.index(path), check.project.document(path))
    else {
        return;
    };
    let text = document.text();
    for table in crate::table::tables(text, &index) {
        let environment = &index.environments[table.environment];
        let float = environment.parent.map(|parent| &index.environments[parent]);
        if table.rows.len() > PAGE_LINES && float.is_some_and(|float| float.name == "table") {
            let place = Some((path, environment.span.clone()));
            let message = "表が、1ページに入らない可能性があります";
            check.add("long-table", Severity::Warning, place, message).certain = false;
        }
        let fixed = table.columns.iter().any(|column| column.align().is_none());
        // 縮める指定がすでにあれば、文字数だけではわからない。
        let from = environment
            .parent
            .map_or(environment.span.start, |parent| index.environments[parent].body.start);
        let first = index.tokens.partition_point(|token| token.start < from);
        let near = index.tokens[first..].iter();
        let shrunk = near.take_while(|token| token.start < environment.span.start).any(|token| {
            matches!(
                &text[token.span()],
                "\\small"
                    | "\\footnotesize"
                    | "\\scriptsize"
                    | "\\tiny"
                    | "\\resizebox"
                    | "\\scalebox"
            )
        });
        let turned = index.ancestor(environment.parent, |name| {
            name.contains("landscape") || name.contains("sideways")
        });
        if fixed || shrunk || turned.is_some() || !table.is_editable() || table.name == "array" {
            continue;
        }
        let width: usize = (0..table.columns.len())
            .map(|column| {
                let cells = table.rows.iter().filter_map(|row| row.cells.get(column));
                let width =
                    |text: &str| text.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum();
                cells
                    .filter(|cell| cell.columns == 1)
                    .map(|cell| width(&cell.text))
                    .max()
                    .unwrap_or(0)
                    + 2
            })
            .sum();
        if width > LINE_WIDTH {
            let place = Some((path, environment.span.clone()));
            check
                .add("overfull-table", Severity::Warning, place, "表が右にはみ出す可能性があります")
                .certain = false;
        }
    }
}

fn files(check: &mut Check<'_>, path: &str) {
    for relation in check.project.relations_of(path) {
        if relation.target.is_some() {
            continue;
        }
        let what = match relation.kind {
            RelationKind::Image => "画像",
            RelationKind::Code => "コードのファイル",
            RelationKind::Bibliography => "文献のファイル",
            _ => "ファイル",
        };
        let message = format!("{what}「{}」がありません", relation.written);
        check.add("missing-file", Severity::Error, Some((path, relation.name_span)), message);
    }
}

fn labels(check: &mut Check<'_>, paths: &[String], complete: bool) {
    let mut known: BTreeMap<String, (String, Span)> = BTreeMap::new();
    let mut works: BTreeMap<String, (String, Span)> = BTreeMap::new();
    let mut external = false;
    for path in paths {
        let Some(index) = check.project.index(path) else { continue };
        for label in &index.labels {
            if let Some((file, span)) = known.get(&label.name) {
                let line = check.project.document(file).map_or(0, |d| d.line_of(span.start));
                let message = format!("ラベル「{}」が2か所にあります", label.name);
                check
                    .add("label", Severity::Error, Some((path, label.name_span.clone())), message)
                    .detail = format!("もう1つは {file} の {} 行目", line + 1);
            } else {
                known.insert(label.name.clone(), (path.clone(), label.name_span.clone()));
            }
        }
        for item in &index.bib_items {
            if let Some((file, span)) = works.get(&item.name) {
                let line = check.project.document(file).map_or(0, |d| d.line_of(span.start));
                let message = format!("文献「{}」が2か所にあります", item.name);
                check
                    .add(
                        "bibitem",
                        Severity::Warning,
                        Some((path, item.name_span.clone())),
                        message,
                    )
                    .detail = format!("もう1つは {file} の {} 行目", line + 1);
            } else {
                works.insert(item.name.clone(), (path.clone(), item.name_span.clone()));
            }
        }
        external |= index.inputs.iter().any(|i| i.name.contains("bib"));
        // `lstlisting` の `label=…` は索引に出ない。
        for name in listing_labels(check.project, path, &index) {
            known.entry(name).or_insert((path.clone(), 0..0));
        }
    }
    if !complete {
        return;
    }
    let mut used: Vec<String> = Vec::new();
    for path in paths {
        let Some(index) = check.project.index(path) else { continue };
        used.extend(index.citations.iter().map(|citation| citation.name.clone()));
        for reference in &index.references {
            if !known.contains_key(&reference.name) {
                let message = format!("ラベル「{}」がありません", reference.name);
                let place = (path.as_str(), reference.name_span.clone());
                check.add("reference", Severity::Warning, Some(place), message);
            }
        }
        for citation in &index.citations {
            if !external && citation.name != "*" && !works.contains_key(&citation.name) {
                let message = format!("文献「{}」がありません", citation.name);
                let place = (path.as_str(), citation.name_span.clone());
                check.add("citation", Severity::Warning, Some(place), message);
            }
        }
    }
    if used.iter().any(|name| name == "*") {
        return;
    }
    for (name, (path, span)) in works.iter().filter(|(name, _)| !used.contains(name)) {
        let message = format!("文献「{name}」は引用されていません");
        check.add("unused-work", Severity::Info, Some((path, span.clone())), message);
    }
}

fn listing_labels(project: &Project, path: &str, index: &Index) -> Vec<String> {
    let Some(document) = project.document(path) else { return Vec::new() };
    let options = index.inputs.iter().filter_map(|call| call.optional()).chain(
        index
            .environments
            .iter()
            .filter(|e| is_code(&e.name))
            .flat_map(|e| e.arguments.iter().filter(|argument| argument.optional)),
    );
    options
        .flat_map(|argument| document.text()[argument.span.clone()].split(','))
        .filter_map(|option| option.trim().strip_prefix("label="))
        .map(|name| name.trim_matches(['{', '}']).to_owned())
        .collect()
}

fn unused(check: &mut Check<'_>, paths: &[String]) {
    let used: Vec<String> = paths
        .iter()
        .flat_map(|path| check.project.relations_of(path))
        .filter_map(|relation| relation.target)
        .collect();
    let root_pdf = check
        .project
        .root()
        .map(|root| format!("{}.pdf", root.rsplit_once('.').map_or(root, |(stem, _)| stem)));
    let mut idle: Vec<String> = check
        .project
        .assets
        .iter()
        .filter(|asset| asset.kind == AssetKind::Image && !used.contains(&asset.path))
        .filter(|asset| Some(&asset.path) != root_pdf.as_ref())
        .map(|asset| format!("画像「{}」は使われていません", asset.path))
        .collect();
    idle.extend(
        check
            .project
            .files
            .iter()
            .filter(|(path, _)| !paths.contains(path) && !is_style(path))
            .filter(|(path, _)| !is_bibliography(path))
            .filter(|(path, _)| check.project.index(path).is_some_and(|i| i.class.is_none()))
            .map(|(path, _)| format!("「{path}」は読み込まれていません")),
    );
    for message in idle {
        check.add("unused-file", Severity::Info, None, message);
    }
}

fn template(check: &mut Check<'_>, paths: &[String], profile: &Profile, facts: &Facts) {
    let project = check.project;
    let mut referred: Vec<String> = Vec::new();
    for path in paths {
        if let Some(index) = project.index(path) {
            referred.extend(index.references.iter().map(|reference| reference.name.clone()));
        }
    }
    for rule in profile.active(facts) {
        match &rule.action {
            Action::HeadingDepth { level } => {
                for path in paths {
                    let Some(index) = project.index(path) else { continue };
                    for heading in index.headings.iter().filter(|h| h.level > *level) {
                        let place = (path.as_str(), heading.span.clone());
                        check.rule(rule, Some(place), "見出しの階層が深すぎます");
                    }
                }
            }
            Action::RequireSection { titles } => {
                for title in titles {
                    let found = paths.iter().any(|path| {
                        let (Some(index), Some(document)) =
                            (project.index(path), project.document(path))
                        else {
                            return false;
                        };
                        index
                            .headings
                            .iter()
                            .any(|h| document.text()[h.title.clone()].trim() == title)
                    });
                    if !found {
                        check.rule(rule, None, format!("「{title}」の節がありません"));
                    }
                }
            }
            Action::CaptionPosition { target, position } => {
                for path in paths {
                    captions(check, rule, path, target, *position);
                }
            }
            Action::RequireReference { targets } => {
                for path in paths {
                    let Some(index) = project.index(path) else { continue };
                    for label in &index.labels {
                        let Some(target) = kind_of(project, &index, label.environment) else {
                            continue;
                        };
                        if targets.iter().any(|t| t == target) && !referred.contains(&label.name) {
                            let what = match target {
                                "figure" => "図",
                                "table" => "表",
                                _ => "式",
                            };
                            let message =
                                format!("{what}「{}」を本文で参照していません", label.name);
                            check.rule(rule, Some((path, label.name_span.clone())), message);
                        }
                    }
                }
            }
            Action::Punctuation { style } => {
                crate::punctuation::diagnose(project, paths, *style, |place, message| {
                    check.rule(rule, Some(place), message);
                });
            }
            Action::CodeFrame => {
                if !frames_by_default(project) {
                    for (path, span) in codes(project, paths, |text| !text.contains("frame=")) {
                        check
                            .rule(
                                rule,
                                Some((path, span)),
                                "コードが枠で囲まれていない可能性があります",
                            )
                            .certain = false;
                    }
                }
            }
            Action::Code { page_break: Some(false), .. } => {
                for (path, span) in codes(project, paths, |_| true) {
                    let Some(document) = project.document(path) else { continue };
                    let lines = document.line_of(span.end) - document.line_of(span.start);
                    if lines > PAGE_LINES {
                        check.rule(rule, Some((path, span)), LONG_CODE).certain = false;
                    }
                }
            }
            Action::ForbidCommand { command, replacement } => {
                for (path, span) in commands(project, paths, command) {
                    let message = match replacement {
                        Some(new) => format!("\\{command} の代わりに \\{new} を使います"),
                        None => format!("\\{command} は使えません"),
                    };
                    check.rule(rule, Some((path, span)), message);
                }
            }
            Action::RewriteCommand { command, before, to } => {
                for (path, span) in rewritten(project, paths, command, before) {
                    let message = format!("「{before}\\{command}」は \\{to} で書きます");
                    check.rule(rule, Some((path, span)), message);
                }
            }
            Action::RequireCommand { command, inside } => {
                let used = commands(project, paths, command);
                if inside.is_empty() && used.is_empty() {
                    check.rule(rule, None, format!("\\{command} がありません"));
                }
                for path in paths.iter().filter(|_| !inside.is_empty()) {
                    let Some(index) = project.index(path) else { continue };
                    for part in index.environments.iter().filter(|e| {
                        let name = e.name.trim_end_matches('*');
                        inside.iter().any(|known| known == name)
                    }) {
                        let has = used.iter().any(|(file, span)| {
                            *file == path
                                && part.body.start <= span.start
                                && span.end <= part.body.end
                        });
                        if !has {
                            let message = format!("{} に \\{command} がありません", part.name);
                            check.rule(rule, Some((path, part.span.clone())), message);
                        }
                    }
                }
            }
            Action::SectionOrder { titles } => section_order(check, rule, paths, titles),
            Action::TitleEnd { targets, ban } => {
                for path in paths {
                    let (Some(index), Some(document)) =
                        (project.index(path), project.document(path))
                    else {
                        continue;
                    };
                    let has = |target: &str| targets.iter().any(|known| known == target);
                    let headings = index.headings.iter().filter(|_| has("heading"));
                    let captions = index.captions.iter().filter(|caption| {
                        kind_of(project, &index, caption.environment).is_some_and(has)
                    });
                    let titles = headings
                        .map(|heading| heading.title.clone())
                        .chain(captions.filter_map(|c| Some(c.required(0)?.span.clone())));
                    for title in titles {
                        let text = document.text()[title.clone()].trim_end();
                        let kept = text.trim_end_matches(|c| ban.contains(c));
                        if kept.len() < text.len() {
                            let span = title.start + kept.len()..title.start + text.len();
                            let what = &text[kept.len()..];
                            let message = format!("題の終わりに「{what}」は書きません");
                            check.rule(rule, Some((path, span)), message);
                        }
                    }
                }
            }
            Action::OnePage { targets } if targets.iter().any(|target| target == "table") => {
                for path in paths {
                    let Some(index) = project.index(path) else { continue };
                    for table in index.environments.iter().filter(|e| e.name == "longtable") {
                        let place = Some((path.as_str(), table.span.clone()));
                        check.rule(rule, place, "表は、ページの途中で切りません");
                    }
                }
            }
            _ => {}
        }
    }
}

/// 定義の中を除いて、その命令を使っている所。
pub fn commands<'a>(project: &Project, paths: &'a [String], name: &str) -> Vec<(&'a str, Span)> {
    let mut found = Vec::new();
    for path in paths {
        let (Some(index), Some(document)) = (project.index(path), project.document(path)) else {
            continue;
        };
        for (number, token) in index.tokens.iter().enumerate() {
            if token.kind == Kind::Command
                && document.text()[token.span()].strip_prefix('\\') == Some(name)
                && !index.is_defined_inside(number)
            {
                found.push((path.as_str(), token.span()));
            }
        }
    }
    found
}

/// `before` に続けて書いた命令。範囲は `before` を含む。
pub fn rewritten<'a>(
    project: &Project,
    paths: &'a [String],
    command: &str,
    before: &str,
) -> Vec<(&'a str, Span)> {
    commands(project, paths, command)
        .into_iter()
        .filter_map(|(path, span)| {
            let head = project.document(path)?.text()[..span.start].strip_suffix(before)?;
            Some((path, head.len()..span.end))
        })
        .collect()
}

/// 1つの文書にレポートをいくつか続けて書くときは、最初の題に戻った所から数え直す。
fn section_order(check: &mut Check<'_>, rule: &Rule, paths: &[String], titles: &[String]) {
    let project = check.project;
    let mut last: Option<usize> = None;
    let mut begun = false;
    for path in paths {
        let (Some(index), Some(document)) = (project.index(path), project.document(path)) else {
            continue;
        };
        for heading in &index.headings {
            let title = document.text()[heading.title.clone()].trim();
            let Some(at) = titles.iter().position(|known| known == title) else { continue };
            match last {
                Some(before) if at < before && !(at == 0 && begun) => {
                    let message = format!("「{title}」は「{}」の前に置きます", titles[before]);
                    check.rule(rule, Some((path, heading.span.clone())), message);
                }
                _ => last = Some(at),
            }
            begun |= at == 0;
        }
    }
}

pub const LONG_CODE: &str = "コードがページをまたぐ可能性があります";

/// 1ページに収まる、コードの行数の目安。
const PAGE_LINES: usize = 45;

/// 枠を付ける設定が、文書かスタイルファイルにある。
fn frames_by_default(project: &Project) -> bool {
    project.files.keys().any(|path| {
        let (Some(index), Some(document)) = (project.index(path), project.document(path)) else {
            return false;
        };
        index
            .settings
            .iter()
            .filter(|call| matches!(call.name.as_str(), "lstset" | "setminted"))
            .any(|call| {
                let text = &document.text()[call.span.clone()];
                text.contains("frame=") && !text.contains("frame=none")
            })
    })
}

/// コードの掲載のうち、オプションが `test` に合うもの。囲む環境の中のものは除く。
fn codes<'a>(
    project: &Project,
    paths: &'a [String],
    test: impl Fn(&str) -> bool,
) -> Vec<(&'a str, Span)> {
    let mut found = Vec::new();
    for path in paths {
        let (Some(index), Some(document)) = (project.index(path), project.document(path)) else {
            continue;
        };
        let environments = index
            .environments
            .iter()
            .filter(|e| is_code(&e.name))
            .map(|e| (e.span.clone(), e.parent, e.arguments.iter().find(|a| a.optional)));
        let calls = index
            .inputs
            .iter()
            .filter(|call| matches!(call.name.as_str(), "lstinputlisting" | "inputminted"))
            .map(|call| (call.span.clone(), call.environment, call.optional()));
        for (span, parent, option) in environments.chain(calls) {
            let framed = index.ancestor(parent, |name| {
                matches!(name, "framed" | "mdframed" | "tcolorbox" | "screen" | "itembox")
            });
            let option = option.map_or("", |option| &document.text()[option.span.clone()]);
            if framed.is_none() && test(option) {
                found.push((path.as_str(), span));
            }
        }
    }
    found
}

/// ラベルが付いているもの。
fn kind_of(project: &Project, index: &Index, environment: Option<usize>) -> Option<&'static str> {
    let syntax = project.syntax();
    if index.ancestor(environment, |name| syntax.figures.iter().any(|f| f == name)).is_some() {
        Some("figure")
    } else if index.ancestor(environment, |name| syntax.tables.iter().any(|t| t == name)).is_some()
    {
        Some("table")
    } else if index
        .math
        .iter()
        .any(|math| math.environment.is_some() && math.environment == environment)
    {
        Some("equation")
    } else {
        None
    }
}

fn captions(check: &mut Check<'_>, rule: &Rule, path: &str, target: &str, position: Position) {
    let Some(index) = check.project.index(path) else { return };
    let syntax = check.project.syntax();
    let names = if target == "figure" { &syntax.figures } else { &syntax.tables };
    for (number, environment) in index.environments.iter().enumerate() {
        if !names.contains(&environment.name) {
            continue;
        }
        let Some(content) = content_of(&index, environment) else { continue };
        for caption in index.captions.iter().filter(|c| c.environment == Some(number)) {
            let above = caption.span.start < content.start;
            let wrong = match position {
                Position::Above => !above,
                Position::Below => above,
            };
            if wrong {
                let what = if target == "figure" { "図" } else { "表" };
                let place = if position == Position::Above { "上" } else { "下" };
                check.rule(
                    rule,
                    Some((path, caption.span.clone())),
                    format!("{what}の題は{place}に置きます"),
                );
            }
        }
    }
}

/// 図表の中身（画像・表・コード）の範囲。
pub fn content_of(index: &Index, environment: &Environment) -> Option<Span> {
    let inside =
        |span: &Span| environment.body.start <= span.start && span.end <= environment.body.end;
    let spans = index
        .images
        .iter()
        .map(|call| &call.span)
        .chain(index.inputs.iter().map(|call| &call.span))
        .chain(
            index
                .environments
                .iter()
                .filter(|e| is_tabular(&e.name) || is_code(&e.name) || e.name == "tikzpicture")
                .map(|e| &e.span),
        )
        .filter(|span| inside(span));
    spans.fold(None, |whole: Option<Span>, span| {
        Some(whole.map_or(span.clone(), |w| w.start.min(span.start)..w.end.max(span.end)))
    })
}

/// コンパイルのメッセージを、文書の位置に結び付ける。
pub fn from_log(
    project: &Project,
    messages: &[Message],
    run: u64,
    area: Option<chart::Area>,
) -> Vec<Diagnostic> {
    let base = project.root().and_then(|r| r.rsplit_once('/')).map_or("", |(folder, _)| folder);
    let mut found: Vec<Diagnostic> = Vec::new();
    for message in messages {
        // 元のエラーだけを出す。続きは詳細に入れる。
        if message.follows.is_some() {
            continue;
        }
        let file = message.file.as_deref().and_then(|name| {
            let path = crate::project::join(base, name)?;
            project.files.keys().find(|known| known.eq_ignore_ascii_case(&path)).cloned()
        });
        let document = file.as_deref().and_then(|file| project.document(file));
        let line = message
            .lines
            .and_then(|(line, _)| line.checked_sub(1))
            .filter(|line| document.is_some_and(|document| *line < document.line_count()));
        let mut detail = message.text.clone();
        for next in messages
            .iter()
            .filter(|m| m.follows.is_some_and(|f| std::ptr::eq(&messages[f], message)))
        {
            detail.push('\n');
            detail.push_str(&next.text);
        }
        let quoted = || message.text.split(['`', '\'']).nth(1).unwrap_or_default().to_owned();
        let (rule, text) = match message.topic {
            Topic::Error => {
                // 辞書にないものは訳さない。元の文は詳細に出る。
                let text = explain(&message.text).map(|found| found.message);
                ("tex-error", text.unwrap_or_else(|| "TeX がこの行で止まりました".to_owned()))
            }
            Topic::Overfull if message.points < 1. => continue,
            Topic::Overfull => {
                let table = file
                    .as_deref()
                    .zip(message.lines)
                    .and_then(|(file, lines)| table_at(project, file, lines, message.in_alignment));
                let width =
                    format!("右に {:.0} mm はみ出しています", (message.points * 0.351_46).max(1.));
                match table {
                    Some(true) => ("overfull-table", format!("表が{width}")),
                    Some(false) => {
                        ("overfull-table", format!("{width}（表が原因の可能性があります）"))
                    }
                    None => ("overfull", format!("行が{width}")),
                }
            }
            // 数ポイントの縦のずれは、見てもわからない。
            Topic::Tall if message.points < 5. => continue,
            Topic::Tall => (
                chart::RULE,
                format!(
                    "ページの下に {} はみ出しています",
                    chart::excess(message.points * 0.351_46)
                ),
            ),
            Topic::UndefinedReference => {
                ("tex-reference", format!("ラベル「{}」がありません", quoted()))
            }
            Topic::UndefinedCitation => {
                ("tex-citation", format!("文献「{}」がありません", quoted()))
            }
            Topic::DuplicateLabel => {
                ("tex-label", format!("ラベル「{}」が2か所にあります", quoted()))
            }
            Topic::MissingCharacter => {
                ("tex-character", "フォントにない文字があり、PDF に出ていません".to_owned())
            }
            Topic::Warning if message.text.contains("Float too large for page") => {
                let place = file.as_deref().zip(message.lines);
                match place.and_then(|(file, (line, _))| too_tall(project, file, line)) {
                    Some(rule) => rule,
                    None => {
                        let over = chart::over(&message.text).unwrap_or(0.);
                        let text = format!("図が下に {} はみ出しています", chart::excess(over));
                        (chart::RULE, text)
                    }
                }
            }
            // それぞれの場所で、もう伝えている。
            Topic::Warning
                if message.text.starts_with("There were ")
                    || message.text.starts_with("Label(s) may have changed") =>
            {
                continue;
            }
            Topic::Warning => {
                let text = explain(&message.text).map(|found| found.message);
                ("tex-warning", text.unwrap_or_else(|| "TeX からの注意があります".to_owned()))
            }
        };
        let severity = match message.topic {
            // 利用者の文書の外で出た注意は、直しようがないので控えめに扱う。
            Topic::Warning if file.is_none() => Severity::Info,
            _ => message.severity,
        };
        // 名前がその行にあれば、そこだけを指す。
        let span = document.zip(line).map(|(document, line)| {
            let range = document.line_range(line);
            let name = quoted();
            let named = matches!(
                message.topic,
                Topic::UndefinedReference | Topic::UndefinedCitation | Topic::DuplicateLabel
            ) && !name.is_empty();
            match document.line(line).find(&name).filter(|_| named) {
                Some(at) => range.start + at..range.start + at + name.len(),
                None => range,
            }
        });
        // 縦のはみ出しは、図の環境を指す。
        let tall = (rule == chart::RULE)
            .then(|| match file.as_deref().zip(message.lines) {
                Some((file, (line, _))) => {
                    chart::tall_at(project, file, line).map(|span| (file.to_owned(), span, true))
                }
                None => chart::only_tall(project, area).map(|(file, span)| (file, span, false)),
            })
            .flatten();
        let certain = tall.as_ref().is_none_or(|(_, _, certain)| *certain);
        let (file, span, line) = match tall {
            Some((file, span, _)) => {
                let line = project.document(&file).map(|document| document.line_of(span.start));
                (Some(file), Some(span), line)
            }
            None => (file, span, line),
        };
        let next = Diagnostic {
            rule: rule.to_owned(),
            severity,
            origin: Origin::Compile(run),
            certain,
            message: text,
            detail,
            file,
            span,
            line,
            log_line: Some(message.log_line),
        };
        let same =
            |known: &Diagnostic| *known == Diagnostic { log_line: known.log_line, ..next.clone() };
        if !found.iter().any(same) {
            found.push(next);
        }
    }
    found.sort_by_key(|d| (d.severity as u8, d.file.clone(), d.line.unwrap_or(usize::MAX)));
    found
}

/// 1ページに入らない図や表（`line` で終わる）の中身。
fn too_tall(project: &Project, file: &str, line: usize) -> Option<(&'static str, String)> {
    let (document, index) = (project.document(file)?, project.index(file)?);
    let number = index.environments.iter().position(|environment| {
        matches!(environment.name.as_str(), "table" | "figure" | "table*" | "figure*")
            && document.line_of(environment.span.end) + 1 == line
    })?;
    let inner = |test: fn(&str) -> bool| {
        index.environments.iter().any(|e| e.parent == Some(number) && test(&e.name))
    };
    let span = &index.environments[number].span;
    let code = crate::pages::listings(document.text(), &index);
    if inner(is_tabular) {
        Some(("long-table", "表が、1ページに入りません".to_owned()))
    } else if code.iter().any(|l| span.start <= l.span.start && l.span.end <= span.end) {
        Some(("long-code", "コードが、1ページに入りません".to_owned()))
    } else {
        None
    }
}

/// 表の中で起きたか。`Some(true)` は確か、`Some(false)` は可能性。
fn table_at(
    project: &Project,
    file: &str,
    (from, to): (usize, usize),
    in_alignment: bool,
) -> Option<bool> {
    let document = project.document(file)?;
    let index = project.index(file)?;
    index
        .environments
        .iter()
        .filter(|environment| is_tabular(&environment.name))
        .filter_map(|environment| {
            let first = document.line_of(environment.span.start) + 1;
            let last = document.line_of(environment.span.end) + 1;
            if from >= first && to <= last {
                Some(in_alignment || (from, to) == (first, last))
            } else if from <= last && first <= to {
                Some(false)
            } else {
                None
            }
        })
        .max()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::tests::Folder;
    use crate::rules::parse_rules;
    use crate::texlog;

    fn rules_of(found: &[Diagnostic]) -> Vec<(&str, Option<usize>)> {
        found.iter().map(|d| (d.rule.as_str(), d.line)).collect()
    }

    #[test]
    fn static_checks() {
        let folder = Folder::new(&[
            (
                "main.tex",
                b"\\documentclass{article}\n\\begin{document}\n\\label{a}\\ref{b}\\cite{c}\n\\input{sub}\n\\includegraphics{none}\n\\textbf{x\n\\end{document}\n",
            ),
            ("sub.tex", b"\\label{a}\\ref{a}\n"),
            ("idle.png", b""),
        ]);
        let project = Project::open(&folder.0).unwrap();
        let found = check(&project, &Profile::default(), &Facts::default());
        assert_eq!(
            rules_of(&found),
            [
                ("missing-file", Some(4)),
                ("brace", Some(5)),
                ("label", Some(0)),
                ("reference", Some(2)),
                ("citation", Some(2)),
                ("unused-file", None),
            ]
        );
    }

    #[test]
    fn works_are_unique_and_cited() {
        let text = |cite: &str| {
            format!(
                "\\documentclass{{article}}\n\\begin{{document}}\n{cite}\n\\begin{{thebibliography}}{{9}}\n\\bibitem{{a}} x\n\\bibitem{{b}} y\n\\bibitem{{b}} z\n\\end{{thebibliography}}\n\\end{{document}}\n"
            )
        };
        let found = |cite: &str| {
            let folder = Folder::new(&[("main.tex", text(cite).as_bytes())]);
            let project = Project::open(&folder.0).unwrap();
            let found = check(&project, &Profile::default(), &Facts::default());
            found.into_iter().map(|d| (d.rule, d.severity)).collect::<Vec<_>>()
        };
        let twice = ("bibitem".to_owned(), Severity::Warning);
        assert_eq!(found("\\cite{b}"), [twice.clone(), ("unused-work".into(), Severity::Info)]);
        assert_eq!(found("\\nocite{*}"), [twice]);
    }

    #[test]
    fn template_rules_report_their_origin() {
        let folder = Folder::new(&[(
            "main.tex",
            "\\documentclass{article}\n\\begin{document}\n\\begin{figure}\n\\caption{x}\\label{f}\n\\includegraphics{a.png}\n\\end{figure}\n\\paragraph{深い}\n\\end{document}\n".as_bytes(),
        ), ("a.png", b"")]);
        let project = Project::open(&folder.0).unwrap();
        let mut issues = Vec::new();
        let text = ["caption_position\"\ntarget = \"figure\"\nposition = \"below", "heading_depth\"\nlevel = 4\nrequired = true\nsource = \"", "require_reference\"\ntargets = [\"figure\"]\nsource = \"", "require_section\"\ntitles = [\"目的\"]\nsource = \""]
            .iter()
            .enumerate()
            .map(|(n, body)| format!("[[rule]]\nid = \"r{n}\"\nbasis = \"confirmed\"\nstatus = \"verified\"\naction = \"{body}\"\n"))
            .collect::<String>();
        let mut rules = parse_rules(&text, "a", &mut issues);
        assert_eq!(issues, []);
        for rule in &mut rules {
            rule.package = "t@1".into();
        }
        let found = check(&project, &Profile::merge(vec![rules]), &Facts::default());
        assert_eq!(
            rules_of(&found),
            [("r1", Some(6)), ("r0", Some(3)), ("r2", Some(3)), ("r3", None)]
        );
        assert_eq!(found[0].origin, Origin::Template("t@1".into()));
    }

    #[test]
    fn added_kinds_are_checked() {
        const GOOD: &str = "basis = \"confirmed\"\nstatus = \"verified\"\n";
        let rules = [
            "id = \"order\"\naction = \"section_order\"\ntitles = [\"目的\", \"方法\", \"考察\"]",
            "id = \"end\"\naction = \"title_end\"\ntargets = [\"heading\", \"table\"]\nban = \"。．\"",
            "id = \"caption\"\naction = \"require_command\"\ncommand = \"caption\"\ninside = [\"table\"]",
            "id = \"date\"\naction = \"require_command\"\ncommand = \"date\"",
            "id = \"bf\"\naction = \"forbid_command\"\ncommand = \"bf\"\nreplacement = \"bfseries\"",
            "id = \"fref\"\naction = \"rewrite_command\"\ncommand = \"ref\"\nbefore = \"図\"\nto = \"fref\"",
            "id = \"whole\"\naction = \"one_page\"\ntargets = [\"table\"]",
        ];
        let rules: String = rules.iter().map(|rule| format!("[[rule]]\n{rule}\n{GOOD}")).collect();
        let mut issues = Vec::new();
        let rules = crate::rules::parse_rules(&rules, "a.toml", &mut issues);
        assert!(issues.is_empty(), "{issues:?}");
        let profile = Profile::merge(vec![rules]);
        let check = |body: &str| {
            let text = format!(
                "\\documentclass{{a}}\n\\newcommand{{\\x}}{{\\bf 図\\ref{{a}}}}\n\\begin{{document}}\n{body}\n\\end{{document}}\n"
            );
            let folder = Folder::new(&[("main.tex", text.as_bytes())]);
            let project = Project::open(&folder.0).unwrap();
            let found = check(&project, &profile, &Facts::default());
            let found = found.into_iter().filter(|d| matches!(d.origin, Origin::Template(_)));
            let mut found: Vec<_> = found
                .map(|d| (d.rule, d.span.map_or(String::new(), |span| text[span].to_owned())))
                .collect();
            found.sort();
            found
        };
        let is = |body: &str, wanted: &[(&str, &str)]| {
            let found = check(body);
            let found: Vec<_> = found.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
            assert_eq!(found, wanted, "{body}");
        };
        // 2つ目のレポートは、最初の題から数え直す。知らない節は、どこにあってもよい。
        is(
            "\\date{}\\section{目的}\\section{課題}\\section{方法}\\section{目的}\\section{考察}",
            &[],
        );
        is(
            "\\date{}\\section{考察}\\section{目的}\\section{方法}",
            &[("order", "\\section{方法}"), ("order", "\\section{目的}")],
        );
        is("\\date{}\\section{目的。}", &[("end", "。")]);
        is("% \\bf\n\\verb|\\bf| \\bf 表\\ref{a}", &[("bf", "\\bf"), ("date", "")]);
        is("\\date{}図\\ref{a}", &[("fref", "図\\ref")]);
        is(
            "\\date{}\\begin{table*}\\end{table*}\\begin{table}\\caption{x．}\\end{table}",
            &[("caption", "\\begin{table*}\\end{table*}"), ("end", "．")],
        );
        is(
            "\\date{}\\begin{longtable}{l}a\\end{longtable}",
            &[("whole", "\\begin{longtable}{l}a\\end{longtable}")],
        );
    }

    #[test]
    fn overfull_is_blamed_on_a_table_only_when_it_is_one() {
        let folder = Folder::new(&[(
            "main.tex",
            b"\\documentclass{article}\n\\begin{document}\n\\begin{tabular}{ll}\na & b\n\\end{tabular}\n\ntext\n\\end{document}\n",
        )]);
        let project = Project::open(&folder.0).unwrap();
        let log = "(./main.tex\nOverfull \\hbox (28.45pt too wide) in alignment at lines 3--5\n\nOverfull \\hbox (28.45pt too wide) in paragraph at lines 7--8\n\nOverfull \\hbox (28.45pt too wide) in paragraph at lines 3--6\n\nOverfull \\hbox (0.2pt too wide) in paragraph at lines 7--8\n";
        let found = from_log(&project, &texlog::parse(log), 1, None);
        let messages: Vec<_> = found.iter().map(|d| d.message.as_str()).collect();
        assert_eq!(
            messages,
            [
                "表が右に 10 mm はみ出しています",
                "右に 10 mm はみ出しています（表が原因の可能性があります）",
                "行が右に 10 mm はみ出しています",
            ]
        );
    }

    #[test]
    fn undefined_reference_points_at_the_name() {
        let text = "\\documentclass{article}\n文章\\tref{tab:x}文章\n";
        let folder = Folder::new(&[("main.tex", text.as_bytes())]);
        let project = Project::open(&folder.0).unwrap();
        let log =
            "(./main.tex\nLaTeX Warning: Reference `tab:x' on page 1 undefined on input line 2.\n";
        let found = from_log(&project, &texlog::parse(log), 1, None);
        assert_eq!(&text[found[0].span.clone().unwrap()], "tab:x");
    }

    #[test]
    fn unknown_position_stays_unknown() {
        let folder = Folder::new(&[("main.tex", b"\\documentclass{article}\n")]);
        let project = Project::open(&folder.0).unwrap();
        let found = from_log(&project, &texlog::parse("./main.tex:99: Oops\n! Bad\n"), 1, None);
        assert!(found.iter().all(|d| d.line.is_none() && d.span.is_none()));
        assert_eq!(found.len(), 2);
    }
}
