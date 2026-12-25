//! 問題の直し方。どれも、変更の確認を通してから使う。

use std::collections::BTreeMap;

use crate::diagnostics::{self, Diagnostic, Origin};
use crate::document::Edit;
use crate::figure;
use crate::index::{Environment, Index, Span};
use crate::project::Project;
use crate::punctuation::{self, Place};
use crate::rules::{Action, Apply, FONT_SIZES, Facts, Profile, Punctuation, Severity, TableFix};
use crate::table;
use crate::url::package_with;

#[derive(Clone, Debug, PartialEq)]
pub struct Fix {
    pub label: String,
    /// 気を付けること。
    pub risk: String,
    /// 変えるファイルと編集。空なら案内だけ。
    pub edits: BTreeMap<String, Vec<Edit>>,
    /// 足すパッケージ。
    pub package: Option<String>,
    /// 確認なしで使ってよい。
    pub safe: bool,
}

pub struct Context<'a> {
    pub project: &'a Project,
    pub profile: &'a Profile,
    pub facts: &'a Facts,
    /// テンプレートの原本。
    pub original: &'a dyn Fn(&str) -> Option<String>,
    /// 組んで測った、本文の大きさ。
    pub area: Option<crate::chart::Area>,
}

/// `from` を含む行から `to` を含む行まで。
fn region(text: &str, from: &str, to: &str) -> Option<Span> {
    let first = text.find(from)?;
    let start = text[..first].rfind('\n').map_or(0, |at| at + 1);
    let next = first + text[first..].find('\n').map_or(text.len() - first, |at| at + 1);
    let end = next + text[next..].find(to)? + to.len();
    let end = end + text[end..].find('\n').unwrap_or(text.len() - end);
    Some(start..start + text[start..end].trim_end_matches('\r').len())
}

/// 変えてはいけない範囲。
pub fn protected(text: &str, profile: &Profile, facts: &Facts) -> Vec<Span> {
    profile
        .active(facts)
        .filter_map(|rule| match &rule.action {
            Action::ProtectRegion { from, to } => region(text, from, to),
            _ => None,
        })
        .collect()
}

impl Context<'_> {
    /// 変更禁止の範囲に触れない編集か。
    pub fn allows(&self, edits: &BTreeMap<String, Vec<Edit>>) -> Result<(), &'static str> {
        for (path, edits) in edits {
            let Some(document) = self.project.document(path) else { continue };
            for span in protected(document.text(), self.profile, self.facts) {
                if edits.iter().any(|edit| {
                    edit.range.start < span.end && span.start < edit.range.end
                        || edit.range.is_empty()
                            && span.start < edit.range.start
                            && edit.range.start < span.end
                }) {
                    return Err(
                        "テンプレートで変更しないと決められた部分のため、変更しませんでした",
                    );
                }
            }
        }
        Ok(())
    }

    /// 変更禁止の範囲を、原本と比べる。
    pub fn check_protected(&self) -> Vec<Diagnostic> {
        let mut found = Vec::new();
        for rule in self.profile.active(self.facts) {
            let Action::ProtectRegion { from, to } = &rule.action else { continue };
            for path in self.project.reachable().into_iter().chain(self.project.styles()) {
                let Some(original) = (self.original)(&path) else { continue };
                let Some(expected) = region(&original, from, to) else { continue };
                let Some(document) = self.project.document(&path) else { continue };
                let current = region(document.text(), from, to);
                let same = current.as_ref().is_some_and(|span| {
                    document.text()[span.clone()].lines().eq(original[expected.clone()].lines())
                });
                if same {
                    continue;
                }
                found.push(Diagnostic {
                    rule: rule.id.clone(),
                    severity: if rule.required { Severity::Error } else { Severity::Warning },
                    origin: Origin::Template(rule.package.clone()),
                    certain: true,
                    message: if current.is_some() {
                        "変更しないと決められた部分が、原本と違います"
                    } else {
                        "変更しないと決められた部分がありません"
                    }
                    .into(),
                    detail: rule.description.clone(),
                    line: current.as_ref().map(|span| document.line_of(span.start)),
                    span: current,
                    file: Some(path),
                    log_line: None,
                });
            }
        }
        found
    }

    /// ルート文書に、パッケージの読み込みを足す。
    pub fn add_package(&self, edits: &mut BTreeMap<String, Vec<Edit>>, name: &str) -> bool {
        if self.facts.packages.iter().any(|known| known == name) {
            return true;
        }
        let Some(root) = self.project.root() else { return false };
        let (Some(document), Some(index)) = (self.project.document(root), self.project.index(root))
        else {
            return false;
        };
        let Some(mut edit) = package_with(document.text(), &index, name, "", document.newline())
        else {
            return false;
        };
        // 変更禁止の範囲に入るなら、その後ろに置く。
        for span in protected(document.text(), self.profile, self.facts) {
            if span.start < edit.range.start && edit.range.start < span.end {
                edit.range = span.end..span.end;
            }
        }
        edits.entry(root.to_owned()).or_default().push(edit);
        true
    }

    pub fn fixes(&self, found: &Diagnostic) -> Vec<Fix> {
        let mut fixes = self.proposals(found);
        // 原本に戻す変更だけは、変更禁止の範囲に触れてよい。
        let restores = self.profile.active(self.facts).any(|rule| {
            rule.id == found.rule && matches!(rule.action, Action::ProtectRegion { .. })
        });
        fixes.retain(|fix| restores || self.allows(&fix.edits).is_ok());
        fixes
    }

    fn proposals(&self, found: &Diagnostic) -> Vec<Fix> {
        let Some(file) = found.file.as_deref() else { return Vec::new() };
        let (Some(document), Some(index)) = (self.project.document(file), self.project.index(file))
        else {
            return Vec::new();
        };
        let text = document.text();
        let one = |label: String, risk: &str, edits: Vec<Edit>| Fix {
            label,
            risk: risk.into(),
            edits: BTreeMap::from([(file.to_owned(), edits)]),
            package: None,
            safe: false,
        };
        if found.rule == "overfull-table" {
            let line = found.line.unwrap_or(0);
            return table_near(&index, document, line)
                .map(|environment| self.table_fixes(file, environment))
                .unwrap_or_default();
        }
        if found.rule == crate::chart::RULE {
            return crate::chart::fixes(self, found);
        }
        if let Some(rule) = self.profile.active(self.facts).find(|rule| {
            rule.id == found.rule && found.origin == Origin::Template(rule.package.clone())
        }) {
            let safe = rule.apply == Apply::SafeAuto;
            return match &rule.action {
                Action::Punctuation { style } => {
                    let styles = match style {
                        Some(style) => vec![*style],
                        None => vec![Punctuation::Comma, Punctuation::Kuten],
                    };
                    styles.into_iter().filter_map(|style| self.punctuation(style, safe)).collect()
                }
                Action::CaptionPosition { .. } => found
                    .span
                    .as_ref()
                    .and_then(|span| move_caption(text, &index, span, document.newline()))
                    .map(|edits| Fix { safe, ..one("題を移す".into(), "", edits) })
                    .into_iter()
                    .collect(),
                Action::ForbidCommand { command, replacement: Some(new) } => {
                    let paths = self.project.reachable();
                    let places = diagnostics::commands(self.project, &paths, command);
                    self.replacing(&places, found, new, safe)
                }
                Action::RewriteCommand { command, before, to } => {
                    let paths = self.project.reachable();
                    let places = diagnostics::rewritten(self.project, &paths, command, before);
                    self.replacing(&places, found, to, safe)
                }
                Action::TitleEnd { .. } => found
                    .span
                    .clone()
                    .map(|span| {
                        let edits = vec![Edit::new(span, String::new())];
                        Fix { safe, ..one("消す".into(), "", edits) }
                    })
                    .into_iter()
                    .collect(),
                Action::ProtectRegion { from, to } => {
                    let fixed = (|| {
                        let original = (self.original)(file)?;
                        let old = &original[region(&original, from, to)?];
                        let new: Vec<&str> = old.lines().collect();
                        let span = found.span.clone()?;
                        Some(vec![Edit::new(span, new.join(document.newline()))])
                    })();
                    return fixed
                        .map(|edits| {
                            one("原本に戻す".into(), "この部分に加えた変更は消えます", edits)
                        })
                        .into_iter()
                        .collect();
                }
                _ => Vec::new(),
            };
        }
        let Some(span) = found.span.clone().filter(|span| span.end <= text.len()) else {
            return Vec::new();
        };
        match found.rule.as_str() {
            "reference" | "tex-reference" => {
                let mut names: Vec<String> = Vec::new();
                for path in self.project.reachable() {
                    if let Some(index) = self.project.index(&path) {
                        names.extend(index.labels.iter().map(|label| label.name.clone()));
                    }
                }
                close(&text[span.clone()], &names)
                    .into_iter()
                    .map(|name| {
                        let label = format!("「{name}」に変える");
                        one(
                            label,
                            "参照先が正しいか確かめてください",
                            vec![Edit::new(span.clone(), name)],
                        )
                    })
                    .collect()
            }
            "missing-file" => {
                let written = &text[span.clone()];
                let names: Vec<String> = self
                    .project
                    .assets
                    .iter()
                    .map(|asset| asset.path.clone())
                    .chain(self.project.files.keys().cloned())
                    .collect();
                same_file(written, &names)
                    .into_iter()
                    .map(|name| {
                        let label = format!("「{name}」に変える");
                        one(
                            label,
                            "中身が正しいか確かめてください",
                            vec![Edit::new(span.clone(), name)],
                        )
                    })
                    .collect()
            }
            "label" => {
                let mut used = Vec::new();
                for path in self.project.reachable() {
                    if let Some(index) = self.project.index(&path) {
                        used.extend(index.labels.iter().map(|label| label.name.clone()));
                    }
                }
                let name = &text[span.clone()];
                let new = (2..).map(|n| format!("{name}-{n}")).find(|new| !used.contains(new));
                new.map(|new| {
                    let label = format!("こちらを「{new}」に変える");
                    let risk = "この名前での参照は、もう1つのほうを指します";
                    one(label, risk, vec![Edit::new(span, new)])
                })
                .into_iter()
                .collect()
            }
            _ => Vec::new(),
        }
    }

    /// 命令を `new` に変える。ほかにもあれば、すべて変える方法も出す。
    fn replacing(
        &self,
        places: &[(&str, Span)],
        found: &Diagnostic,
        new: &str,
        safe: bool,
    ) -> Vec<Fix> {
        let fix = |label: String, places: Vec<&(&str, Span)>| {
            let mut edits: BTreeMap<String, Vec<Edit>> = BTreeMap::new();
            for (path, span) in places {
                let edit = Edit::new(span.clone(), format!("\\{new}"));
                edits.entry((*path).to_owned()).or_default().push(edit);
            }
            Fix { label, risk: String::new(), edits, package: None, safe }
        };
        let here = places.iter().find(|(path, span)| {
            found.file.as_deref() == Some(*path) && found.span.as_ref() == Some(span)
        });
        let Some(here) = here else { return Vec::new() };
        let mut fixes = vec![fix(format!("\\{new} に変える"), vec![here])];
        if places.len() > 1 {
            let label = format!("{} か所をすべて \\{new} に変える", places.len());
            fixes.push(fix(label, places.iter().collect()));
        }
        fixes
    }

    /// 文書全体の句読点をそろえる。引用やコードには触れない。
    pub fn punctuation(&self, style: Punctuation, safe: bool) -> Option<Fix> {
        let mut edits = BTreeMap::new();
        for path in self.project.reachable() {
            let (Some(document), Some(index)) =
                (self.project.document(&path), self.project.index(&path))
            else {
                continue;
            };
            let text = document.text();
            let survey =
                punctuation::survey(text, &index, self.project.syntax(), index.body(text.len()));
            let places = [Place::Body, Place::Heading, Place::Caption, Place::Argument];
            let changes = punctuation::edits(text, &survey, &places, style);
            if !changes.is_empty() {
                edits.insert(path, changes);
            }
        }
        let name = if style == Punctuation::Comma { "，．" } else { "、。" };
        (!edits.is_empty()).then(|| Fix {
            label: format!("「{name}」にそろえる"),
            risk: String::new(),
            edits,
            package: None,
            safe,
        })
    }

    /// 表の幅を収める方法。文字の小さくなりにくい順に並べる。
    pub fn table_fixes(&self, file: &str, number: usize) -> Vec<Fix> {
        let (Some(document), Some(index)) = (self.project.document(file), self.project.index(file))
        else {
            return Vec::new();
        };
        let text = document.text();
        let newline = document.newline();
        let Some(environment) = index.environments.get(number) else { return Vec::new() };
        let table = table::read(text, &index, number);
        let mut allowed: Vec<TableFix> = vec![
            TableFix::Wrap,
            TableFix::ColumnWidth,
            TableFix::ColumnSpace,
            TableFix::FontSize,
            TableFix::Shrink,
            TableFix::Landscape,
            TableFix::Split,
        ];
        let mut smallest = "footnotesize".to_owned();
        for rule in self.profile.active(self.facts) {
            if let Action::TableFixes { allowed: list, smallest: size } = &rule.action {
                allowed.retain(|fix| list.contains(fix));
                smallest.clone_from(size);
            }
        }
        // 幅がいちばん要る列。
        let widest = (0..table.columns.len())
            .filter(|column| table.columns[*column].align().is_some())
            .max_by_key(|column| {
                table
                    .rows
                    .iter()
                    .filter_map(|row| row.cells.get(*column))
                    .filter(|cell| cell.columns == 1)
                    .map(|cell| {
                        cell.text.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum::<usize>()
                    })
                    .max()
            })
            .filter(|_| table.is_editable());
        let float = index.ancestor(environment.parent, |name| {
            let syntax = self.project.syntax();
            syntax.tables.iter().chain(&syntax.figures).any(|known| known == name)
        });
        let start = environment.span.start;
        let end = environment.span.end;
        // 図表の外では、表だけに効くように括弧で囲む。
        let before = |command: String| match float {
            Some(_) => vec![Edit::insert(start, format!("{command}{newline}  "))],
            None => vec![Edit::insert(start, format!("{{{command} ")), Edit::insert(end, "}")],
        };
        let mut fixes = Vec::new();
        let mut add = |label: &str, risk: &str, edits: Vec<Edit>, package: Option<&str>| {
            let mut all = BTreeMap::new();
            if !edits.is_empty() {
                all.insert(file.to_owned(), edits);
            }
            let missing = package.filter(|name| !self.facts.packages.iter().any(|p| p == name));
            if let Some(name) = missing
                && !self.add_package(&mut all, name)
            {
                return;
            }
            fixes.push(Fix {
                label: label.into(),
                risk: risk.into(),
                edits: all,
                package: missing.map(str::to_owned),
                safe: false,
            });
        };
        for fix in allowed {
            match fix {
                TableFix::Wrap => {
                    let Some(column) = widest.filter(|_| environment.name == "tabular") else {
                        continue;
                    };
                    let name = start + "\\begin{".len();
                    let close = end - "tabular}".len();
                    add(
                        "長い列を折り返す",
                        "表の幅が、本文の幅いっぱいになります",
                        vec![
                            Edit::new(name..name + "tabular}".len(), "tabularx}{\\linewidth}"),
                            Edit::new(table.columns[column].span.clone(), "X"),
                            Edit::new(close..close + "tabular".len(), "tabularx"),
                        ],
                        Some("tabularx"),
                    );
                }
                TableFix::ColumnWidth => {
                    let Some(column) = widest else { continue };
                    let share = (0.9 / table.columns.len() as f32).max(0.3);
                    add(
                        "長い列の幅を決める",
                        "この列は左寄せになります",
                        vec![Edit::new(
                            table.columns[column].span.clone(),
                            format!("p{{{share:.2}\\linewidth}}"),
                        )],
                        None,
                    );
                }
                TableFix::ColumnSpace => {
                    add("列の間を詰める", "", before("\\setlength{\\tabcolsep}{3pt}".into()), None)
                }
                TableFix::FontSize => {
                    let current = size_command(text, &index, environment, float);
                    let now = current.as_ref().map_or(0, |(size, _)| *size);
                    let limit = FONT_SIZES.iter().position(|size| *size == smallest).unwrap_or(2);
                    if now >= limit {
                        continue;
                    }
                    let command = format!("\\{}", FONT_SIZES[now + 1]);
                    let edits = match current {
                        Some((_, span)) => vec![Edit::new(span, command)],
                        None => before(command),
                    };
                    add("文字を小さくする", "本文より小さくなります", edits, None);
                }
                TableFix::Shrink => add(
                    "表全体を縮める",
                    "文字と線の太さが、ほかの表とそろわなくなります",
                    vec![
                        Edit::insert(
                            start,
                            format!("\\resizebox{{\\linewidth}}{{!}}{{%{newline}  "),
                        ),
                        Edit::insert(end, "}"),
                    ],
                    Some("graphicx"),
                ),
                TableFix::Landscape => {
                    let Some(float) = float else { continue };
                    let span = &index.environments[float].span;
                    add(
                        "横向きのページに置く",
                        "表の前後でページが変わります",
                        vec![
                            Edit::insert(span.start, format!("\\begin{{landscape}}{newline}")),
                            Edit::insert(span.end, format!("{newline}\\end{{landscape}}")),
                        ],
                        Some("pdflscape"),
                    );
                }
                TableFix::Split => {
                    add("表を2つに分ける", "ソースで行か列を分けてください", Vec::new(), None);
                }
            }
        }
        fixes
    }
}

/// 表のすぐ前にある、文字の大きさのコマンド。
fn size_command(
    text: &str,
    index: &Index,
    environment: &Environment,
    float: Option<usize>,
) -> Option<(usize, Span)> {
    let from = index.environments[float?].body.start;
    index
        .tokens
        .iter()
        .filter(|token| from <= token.start && token.end <= environment.span.start)
        .filter_map(|token| {
            let name = text[token.span()].strip_prefix('\\')?;
            Some((FONT_SIZES.iter().position(|size| *size == name)?, token.span()))
        })
        .next_back()
}

fn table_near(index: &Index, document: &crate::document::Document, line: usize) -> Option<usize> {
    let range = document.line_range(line.min(document.line_count().saturating_sub(1)));
    let touches = |span: &Span| span.start <= range.end && range.start <= span.end;
    (0..index.environments.len())
        .filter(|number| crate::index::is_tabular(&index.environments[*number].name))
        .find(|number| {
            let environment = &index.environments[*number];
            touches(&environment.span)
                || environment.parent.is_some_and(|parent| {
                    let parent = &index.environments[parent];
                    parent.name != "document" && touches(&parent.span)
                })
        })
}

/// 題（続くラベルも）を、中身の反対側へ移す。
fn move_caption(text: &str, index: &Index, span: &Span, newline: &str) -> Option<Vec<Edit>> {
    let caption = index.captions.iter().find(|call| call.span.start == span.start)?;
    let environment = &index.environments[caption.environment?];
    let content = diagnostics::content_of(index, environment)?;
    let mut end = caption.span.end;
    // すぐ後ろのラベルは、題の番号を指すので一緒に動かす。
    for label in &index.labels {
        if label.span.start >= end && text[end..label.span.start].trim().is_empty() {
            end = label.span.end;
        }
    }
    let moved = &text[caption.span.start..end];
    let line = |at: usize| text[..at].rfind('\n').map_or(0, |found| found + 1);
    let start = line(caption.span.start);
    let rest = text[end..].find('\n').map_or(text.len(), |at| end + at + 1);
    // 題だけの行なら、行ごと動かす。
    let alone =
        text[start..caption.span.start].trim().is_empty() && text[end..rest].trim().is_empty();
    let removed = if alone { start..rest } else { caption.span.start..end };
    let target_line = line(content.start);
    let lead = &text[target_line..content.start];
    let indent = if lead.trim().is_empty() { lead } else { "" };
    let insert = if caption.span.start > content.start {
        Edit::insert(content.start, format!("{moved}{newline}{indent}"))
    } else {
        let line_end = text[content.end..environment.body.end]
            .find('\n')
            .map_or(environment.body.end, |at| content.end + at);
        let at = text[..line_end].trim_end_matches('\r').len();
        // 行の残りに注釈しかないときだけ、その後ろへ置く。
        let rest = text[content.end..at].trim();
        let at = if rest.is_empty() || rest.starts_with('%') { at } else { content.end };
        Edit::insert(at, format!("{newline}{indent}{moved}"))
    };
    Some(vec![Edit::new(removed, ""), insert])
}

/// 綴りが近い名前。多くても3つ。
fn close(name: &str, names: &[String]) -> Vec<String> {
    let mut found: Vec<(f32, &String)> = names
        .iter()
        .map(|known| (similar::TextDiff::from_chars(name, known.as_str()).ratio(), known))
        .filter(|(ratio, _)| *ratio >= 0.6)
        .collect();
    found.sort_by(|a, b| b.0.total_cmp(&a.0));
    found.dedup_by(|a, b| a.1 == b.1);
    found.into_iter().take(3).map(|(_, name)| name.clone()).collect()
}

/// 別の場所にある、同じ名前のファイル。
fn same_file(written: &str, names: &[String]) -> Vec<String> {
    let base = |name: &str| {
        let name = name.rsplit(['/', '\\']).next().unwrap_or(name).to_lowercase();
        name.rsplit_once('.').map_or(name.clone(), |(stem, _)| stem.to_owned())
    };
    let wanted = base(written);
    names.iter().filter(|name| base(name) == wanted).take(3).cloned().collect()
}

/// 図の題を置く場所が、上と決まっているか。
pub fn caption_above(profile: &Profile, facts: &Facts, target: &str, default: bool) -> bool {
    profile
        .active(facts)
        .find_map(|rule| match &rule.action {
            Action::CaptionPosition { target: t, position } if t == target => {
                Some(*position == crate::rules::Position::Above)
            }
            _ => None,
        })
        .unwrap_or(default)
}

/// 図表の置き方を変える変更。
pub fn placement(
    context: &Context<'_>,
    file: &str,
    environment: usize,
    method: crate::rules::Placement,
) -> Option<BTreeMap<String, Vec<Edit>>> {
    let document = context.project.document(file)?;
    let index = context.project.index(file)?;
    let choices = figure::placements(context.profile, context.facts);
    let choice = choices.get(&method)?;
    let edits =
        figure::place(document.text(), &index, environment, method, choice, document.newline());
    let mut all = BTreeMap::from([(file.to_owned(), edits)]);
    if let Some(package) = &choice.1
        && !context.add_package(&mut all, package)
    {
        return None;
    }
    Some(all)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::tests::Folder;
    use crate::rules::parse_rules;

    fn with<T>(
        text: &str,
        rules: &str,
        original: Option<&str>,
        run: impl FnOnce(&Context<'_>, Vec<Diagnostic>) -> T,
    ) -> T {
        let folder = Folder::new(&[("main.tex", text.as_bytes()), ("図/a.png", b"x")]);
        let mut issues = Vec::new();
        let rules = parse_rules(rules, "r", &mut issues);
        assert!(issues.is_empty(), "{issues:?}");
        let profile = Profile::merge(vec![rules]);
        let mut project = Project::open(&folder.0).unwrap();
        let facts = diagnostics::facts(&project, None);
        project.set_syntax(profile.syntax(&facts));
        let original = original.map(str::to_owned);
        let read = move |_: &str| original.clone();
        let context = Context {
            project: &project,
            profile: &profile,
            facts: &facts,
            original: &read,
            area: None,
        };
        let mut found = diagnostics::check(&project, &profile, &facts);
        found.extend(context.check_protected());
        run(&context, found)
    }

    fn applied(context: &Context<'_>, fix: &Fix) -> String {
        let document = context.project.document("main.tex").unwrap();
        document.preview(&fix.edits["main.tex"], 0..document.text().len()).unwrap().text
    }

    const HEAD: &str = "\\documentclass{jarticle}\n\\usepackage{a}\n\\begin{document}\n";

    fn rule(action: &str) -> String {
        format!("[[rule]]\nid = \"r\"\nbasis = \"confirmed\"\nstatus = \"verified\"\n{action}\n")
    }

    #[test]
    fn captions_move_with_their_label() {
        let text = format!(
            "{HEAD}\\begin{{table}}\n  \\begin{{tabular}}{{l}}a\\end{{tabular}}\n  \\caption{{x}}\\label{{t}}\n\\end{{table}}\n\\end{{document}}\n"
        );
        let rules = rule("action = \"caption_position\"\ntarget = \"table\"\nposition = \"above\"");
        with(&text, &rules, None, |context, found| {
            let problem = found.iter().find(|d| d.rule == "r").unwrap();
            let result = applied(context, &context.fixes(problem)[0]);
            assert!(result.contains("\\begin{table}\n  \\caption{x}\\label{t}\n  \\begin{tabular}{l}a\\end{tabular}\n\\end{table}"), "{result}");
        });
        let below = rules.replace("above", "below");
        let turned = text
            .replace("  \\caption{x}\\label{t}\n", "")
            .replace("\\begin{table}\n", "\\begin{table}\n  \\caption{x}\\label{t}\n");
        with(&turned, &below, None, |context, found| {
            let problem = found.iter().find(|d| d.rule == "r").unwrap();
            assert_eq!(applied(context, &context.fixes(problem)[0]), text);
        });
    }

    #[test]
    fn tables_have_ordered_fixes() {
        let text = format!(
            "{HEAD}\\begin{{table}}\n  \\small\n  \\begin{{tabular}}{{l|l}}a & 長い長い説明\\end{{tabular}}\n\\end{{table}}\n\\end{{document}}\n"
        );
        with(&text, "", None, |context, _| {
            let index = context.project.index("main.tex").unwrap();
            let number = index.environments.iter().position(|e| e.name == "tabular").unwrap();
            let fixes = context.table_fixes("main.tex", number);
            assert_eq!(fixes.len(), 7);
            let wrapped = applied(context, &fixes[0]);
            assert!(
                wrapped
                    .contains("\\begin{tabularx}{\\linewidth}{l|X}a & 長い長い説明\\end{tabularx}"),
                "{wrapped}"
            );
            assert!(wrapped.contains("\\usepackage{a}\n\\usepackage{tabularx}\n"));
            assert_eq!(fixes[0].package.as_deref(), Some("tabularx"));
            let smaller = applied(context, &fixes[3]);
            assert!(smaller.contains("\\footnotesize") && !smaller.contains("\\small\n"));
            assert!(fixes[6].edits.is_empty(), "分割は案内だけ");
        });
        let limited = rule(
            "action = \"table_fixes\"\nallowed = [\"wrap\", \"font_size\"]\nsmallest = \"small\"",
        );
        with(&text, &limited, None, |context, _| {
            let index = context.project.index("main.tex").unwrap();
            let number = index.environments.iter().position(|e| e.name == "tabular").unwrap();
            assert_eq!(context.table_fixes("main.tex", number).len(), 1);
        });
    }

    #[test]
    fn protected_parts_are_checked_and_kept() {
        let text = "\\documentclass{a}\n% 変更しない\n\\usepackage{b}\n\\setlength{\\x}{1pt}\n% ここまで\n\\begin{document}\n\\ref{sec:aa}\\label{sec:ab}\\includegraphics{b/a}\n\\end{document}\n";
        let rules = rule(
            "action = \"protect_region\"\nfrom = \"変更しない\"\nto = \"ここまで\"\nrequired = true",
        );
        with(text, &rules, Some(&text.replace('\n', "\r\n")), |context, found| {
            assert!(found.iter().all(|d| d.rule != "r"), "改行の違いは問題にしない");
            let mut edits = BTreeMap::new();
            assert!(context.add_package(&mut edits, "tabularx"));
            assert!(context.allows(&edits).is_ok());
            let at = text.find("1pt").unwrap();
            let bad = BTreeMap::from([("main.tex".to_owned(), vec![Edit::insert(at, "x")])]);
            assert!(context.allows(&bad).is_err());
            // 近い名前と、同じ名前のファイル。
            let by = |rule: &str| context.fixes(found.iter().find(|d| d.rule == rule).unwrap());
            assert!(applied(context, &by("reference")[0]).contains("\\ref{sec:ab}"));
            assert!(applied(context, &by("missing-file")[0]).contains("{図/a.png}"));
        });
        let original = text.replace("1pt", "2pt");
        with(text, &rules, Some(&original), |context, found| {
            let problem = found.iter().find(|d| d.rule == "r").unwrap();
            assert_eq!(applied(context, &context.fixes(problem)[0]), original);
        });
    }

    #[test]
    fn commands_are_rewritten() {
        let text = "\\documentclass{a}\\begin{document}\\section{目的。}図\\ref{a} 図\\ref{b} {\\bf x}\\end{document}";
        let rules = [
            "action = \"rewrite_command\"\ncommand = \"ref\"\nbefore = \"図\"\nto = \"fref\"",
            "action = \"forbid_command\"\ncommand = \"bf\"\nreplacement = \"bfseries\"",
            "action = \"forbid_command\"\ncommand = \"bf\"",
            "action = \"title_end\"\ntargets = [\"heading\"]\nban = \"。\"",
        ];
        let results = rules.map(|action| {
            with(text, &rule(action), None, |context, found| {
                let found = found.iter().find(|d| d.origin != Origin::Static).unwrap();
                let fixes = context.fixes(found);
                fixes.iter().map(|fix| applied(context, fix)).collect::<Vec<_>>()
            })
        });
        assert_eq!(
            results[0],
            [text.replacen("図\\ref", "\\fref", 1), text.replace("図\\ref", "\\fref")]
        );
        assert_eq!(results[1], [text.replace("\\bf", "\\bfseries")]);
        assert!(results[2].is_empty());
        assert_eq!(results[3], [text.replace('。', "")]);
    }

    #[test]
    fn mixed_punctuation_offers_both_ways() {
        let text = format!("{HEAD}目的、結果．\n% 、\n\\end{{document}}\n");
        with(&text, &rule("action = \"punctuation\""), None, |context, found| {
            let problem = found.iter().find(|d| d.rule == "r").unwrap();
            let fixes = context.fixes(problem);
            assert_eq!(fixes.len(), 2);
            let result = applied(context, &fixes[0]);
            assert!(result.contains("目的，結果．\n% 、"), "{result}");
        });
    }
}
