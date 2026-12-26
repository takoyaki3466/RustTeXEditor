//! `map`・`show`・`diff` の短い文字の形。

use serde_json::{Value, json};
use te_core::compile::{self, Built};
use te_core::desk::Desk;
use te_core::diagnostics::{Diagnostic, Origin};
use te_core::document::Side;
use te_core::elements::{self, Element, Elements, Kind};
use te_core::explain;
use te_core::gate::{self, Fault};
use te_core::operations;
use te_core::rules::Severity;
use te_core::session::{Failure, Session};
use te_core::table;

use crate::{Answer, Args, Result};

/// 一覧に出す見出しの長さ。
const TITLE: usize = 24;

fn find(session: &Session, all: &Elements, id: &str) -> Result<usize> {
    all.find(&session.desk.project, id).ok_or_else(|| {
        let fault = Fault::new("stale", "この ID はもうない。map で確かめる").of(id);
        Failure::Refused(vec![fault]).into()
    })
}

/// その文字をソースに含む要素だけを残す。
fn holding(session: &Session, all: &Elements, chosen: &mut Vec<usize>, text: &str) -> Result<()> {
    let project = &session.desk.project;
    chosen.retain(|number| elements::source(project, &all.list[*number]).contains(text));
    if chosen.is_empty() {
        let fault = Fault::new("none", "この文字を含む要素がない");
        return Err(Failure::Refused(vec![fault]).into());
    }
    Ok(())
}

/// 見出しと、その中にある要素。
fn inside(all: &Elements, heading: usize) -> Vec<usize> {
    let level = all.list[heading].level;
    let rest = all.list.iter().enumerate().skip(heading + 1);
    let end = rest
        .clone()
        .find(|(_, e)| e.kind == Kind::Heading && e.level <= level || e.parent.is_none())
        .map_or(all.list.len(), |(number, _)| number);
    (heading..end).filter(|number| all.list[*number].kind != Kind::Work).collect()
}

fn name(element: &Element) -> String {
    match element.level {
        // `level` の 1 が `\section`。
        Some(level) => format!("h{}", i32::from(level) - 1),
        None => element.kind.name().to_owned(),
    }
}

pub fn map(session: &Session, args: &Args) -> Result<Answer> {
    let all = session.elements();
    let project = &session.desk.project;
    let mut chosen: Vec<usize> = match &args.within {
        Some(id) => {
            let number = find(session, &all, id)?;
            if all.list[number].kind == Kind::Heading { inside(&all, number) } else { vec![number] }
        }
        None => (0..all.list.len()).collect(),
    };
    let kinds: Vec<Kind> = args.names.iter().filter_map(|name| Kind::parse(name)).collect();
    if let Some(text) = &args.find {
        holding(session, &all, &mut chosen, text)?;
    }
    let brief = args.names.is_empty() && args.find.is_none();
    let shown = |kind: Kind| match brief {
        true => !matches!(kind, Kind::Paragraph | Kind::Other),
        false => args.names.is_empty() || kinds.contains(&kind),
    };
    let found = session.desk.check();
    let errors = found.iter().filter(|problem| gate::stops(problem)).count();
    let warnings = found.iter().filter(|p| !gate::stops(p) && p.severity != Severity::Info).count();
    let steps = session.steps();
    let paragraphs = |heading: Option<usize>| {
        let own =
            |n: &&usize| all.list[**n].kind == Kind::Paragraph && all.list[**n].parent == heading;
        chosen.iter().filter(own).count()
    };
    let users = if args.names.iter().any(|name| name == "ref") {
        references(session, &all, &chosen)
    } else {
        Vec::new()
    };
    if args.has("--json") {
        let list: Vec<Value> = chosen
            .iter()
            .map(|number| (*number, &all.list[*number]))
            .filter(|(_, element)| shown(element.kind))
            .map(|(number, element)| {
                let mut value = json!({
                    "id": element.id, "kind": name(element), "file": element.file,
                    "title": elements::title(project, element, TITLE),
                });
                if !element.unique {
                    value["same"] = 1.into();
                }
                if element.kind == Kind::Heading && brief {
                    value["p"] = paragraphs(Some(number)).into();
                }
                value
            })
            .collect();
        let mut value = json!({
            "ok": 1, "rev": all.rev, "steps": steps, "err": errors, "w": warnings, "list": list,
        });
        if !users.is_empty() {
            value["ref"] = users.into_iter().collect();
        }
        return Ok(Answer::json(&value));
    }
    let mut out = format!("rev {}", all.rev);
    if steps > 0 {
        out += &format!(" temp {steps}");
    }
    if errors + warnings > 0 {
        out += &format!(" err {errors} warn {warnings}");
    }
    let loose = paragraphs(None);
    if brief && loose > 0 {
        out += &format!(" (p{loose})");
    }
    for number in &chosen {
        let element = &all.list[*number];
        if !shown(element.kind) {
            continue;
        }
        let mark = if element.unique { "" } else { "!" };
        let title = elements::title(project, element, TITLE);
        out += &format!("\n{} {}{mark} {title}", name(element), element.id);
        if brief && element.kind == Kind::Heading {
            let count = paragraphs(Some(*number));
            if count > 0 {
                out += &format!(" (p{count})");
            }
        }
    }
    for (label, ids) in users {
        out += &format!("\nref {label} <- {}", ids.join(" "));
    }
    Ok(Answer::text(out))
}

/// ラベルごとの、参照している要素。
fn references(session: &Session, all: &Elements, chosen: &[usize]) -> Vec<(String, Vec<String>)> {
    let project = &session.desk.project;
    let mut found: Vec<(String, Vec<String>)> = Vec::new();
    for path in project.reachable() {
        let Some(index) = project.index(&path) else { continue };
        for named in index.references.iter().chain(&index.citations) {
            let holder = chosen.iter().map(|number| &all.list[*number]).find(|element| {
                element.file == path
                    && element.span.start <= named.span.start
                    && named.span.end <= element.span.end
            });
            let Some(holder) = holder else { continue };
            match found.iter_mut().find(|(label, _)| *label == named.name) {
                Some((_, ids)) if ids.contains(&holder.id) => {}
                Some((_, ids)) => ids.push(holder.id.clone()),
                None => found.push((named.name.clone(), vec![holder.id.clone()])),
            }
        }
    }
    found
}

pub fn show(session: &Session, args: &Args) -> Result<Answer> {
    let all = session.elements();
    let project = &session.desk.project;
    let mut chosen: Vec<usize> = Vec::new();
    for id in &args.names {
        let number = find(session, &all, id)?;
        let more = if all.list[number].kind == Kind::Heading {
            inside(&all, number)
        } else {
            vec![number]
        };
        for number in more {
            if !chosen.contains(&number) {
                chosen.push(number);
            }
        }
    }
    if let Some(text) = &args.find {
        if args.names.is_empty() {
            chosen = (0..all.list.len()).collect();
        }
        holding(session, &all, &mut chosen, text)?;
    }
    let hash = |element: &Element| elements::short(&[elements::source(project, element)], 5);
    if args.has("--json") {
        let list: Vec<Value> = chosen
            .iter()
            .map(|number| &all.list[*number])
            .map(|element| {
                json!({
                    "id": element.id, "kind": name(element), "if": hash(element),
                    "file": element.file, "tex": elements::source(project, element),
                })
            })
            .collect();
        return Ok(Answer::json(&json!({"ok": 1, "rev": all.rev, "list": list})));
    }
    let mut parts = Vec::new();
    for number in chosen {
        let element = &all.list[number];
        let mut head = element.id.clone();
        if !element.unique {
            head += "!";
        }
        // ハッシュの ID は、それ自体が中身を確かめている。
        if element.label.is_some() {
            head += &format!(" #{}", hash(element));
        }
        let grid = match element.kind {
            _ if args.has("--tex") => None,
            Kind::Table => grid(session, element),
            Kind::Flow => flow(session, element),
            _ => None,
        };
        let source = || elements::source(project, element).replace("\r\n", "\n");
        parts.push(format!("{head}\n{}", grid.unwrap_or_else(source)));
    }
    Ok(Answer::text(parts.join("\n")))
}

/// フローチャートの、`flow` に渡せる形の手順。
fn flow(session: &Session, element: &Element) -> Option<String> {
    let project = &session.desk.project;
    let steps = operations::steps_of(elements::source(project, element))?;
    let lines: Vec<String> = steps.as_array()?.iter().map(Value::to_string).collect();
    Some(format!("{}\n{}", elements::title(project, element, usize::MAX), lines.join("\n")))
}

/// 表の、行ごとの形。直せない表は、ソースのまま出す。
fn grid(session: &Session, element: &Element) -> Option<String> {
    let project = &session.desk.project;
    let index = project.index(&element.file)?;
    let text = project.document(&element.file)?.text();
    let mut inner = table::tables(text, &index).into_iter().filter(|table| {
        element.span.start <= table.span.start && table.span.end <= element.span.end
    });
    let table = inner.next().filter(|table| table.is_editable())?;
    if inner.next().is_some() {
        return None;
    }
    let aligns: String = table
        .columns
        .iter()
        .map(|column| match column.align() {
            Some(table::Align::Left) => 'l',
            Some(table::Align::Center) => 'c',
            Some(table::Align::Right) => 'r',
            None => '?',
        })
        .collect();
    let title = elements::title(project, element, usize::MAX);
    let last = (b'A' + (table.columns.len().clamp(1, 26) - 1) as u8) as char;
    let mut out = format!("{title}\nA-{last} {aligns}");
    for (number, row) in table.rows.iter().enumerate() {
        let cells: Vec<String> = row
            .cells
            .iter()
            .map(|cell| {
                let text = cell.text.split_whitespace().collect::<Vec<_>>().join(" ");
                if cell.columns > 1 { format!("{text}<{}", cell.columns) } else { text }
            })
            .collect();
        out += &format!("\n{}|{}", number + 1, cells.join("|"));
    }
    Some(out)
}

pub fn problem(desk: &Desk, all: &Elements, problem: &Diagnostic, long: bool) -> Value {
    let more = match problem.origin {
        Origin::Compile(_) => match explain::explain(&problem.detail) {
            Some(found) => found.hint.to_owned(),
            // 訳のないものは、TeX の文をそのまま渡す。
            None => problem.detail.lines().next().unwrap_or("").chars().take(120).collect(),
        },
        _ => String::new(),
    };
    let hint = [problem.message.as_str(), &more].join(if more.is_empty() { "" } else { "。" });
    let mut value = json!({"code": problem.rule, "hint": hint});
    let place = problem.file.as_deref().zip(problem.span.as_ref());
    let element = place.and_then(|(file, span)| {
        all.list.iter().find(|element| {
            element.file == file
                && element.span.start <= span.start
                && span.start < element.span.end
        })
    });
    if let Some(element) = element {
        value["id"] = element.id.clone().into();
    }
    if long {
        value["file"] = problem.file.clone().into();
        value["detail"] = problem.detail.clone().into();
        let text =
            place.and_then(|(file, span)| desk.project.document(file)?.text().get(span.clone()));
        value["at"] = text.map(|text| text.chars().take(80).collect::<String>()).into();
    }
    value
}

/// 一度に返す問題の数。
const MANY: usize = 20;

pub fn built(desk: &Desk, built: &Built) -> Value {
    let (found, _) = compile::problems(desk, &built.log);
    let all = Elements::read(&desk.project);
    let (errors, warnings): (Vec<_>, Vec<_>) =
        found.iter().partition(|problem| problem.severity == Severity::Error);
    let list = |list: &[&Diagnostic]| -> Value {
        list.iter().take(MANY).map(|found| problem(desk, &all, found, false)).collect()
    };
    let mut value = json!({"ok": u8::from(built.ok)});
    if let Some(pages) = built.pages {
        value["pages"] = pages.into();
    }
    if !errors.is_empty() || !built.ok {
        value["err"] = list(&errors);
    }
    if !warnings.is_empty() {
        value["w"] = list(&warnings);
    }
    let more = errors.len().saturating_sub(MANY) + warnings.len().saturating_sub(MANY);
    if more > 0 {
        value["more"] = more.into();
    }
    value
}

pub fn diff(session: &Session, args: &Args) -> Result<Answer> {
    let all = session.diff()?;
    let sign = |side: &Side| match side {
        Side::Removed => "-",
        Side::Added => "+",
        Side::Same => " ",
    };
    let mut out = String::new();
    let mut list = Vec::new();
    for (path, hunks) in &all {
        out += &format!("{path}\n");
        let mut lines = Vec::new();
        for hunk in hunks {
            for (side, line) in hunk.lines.iter().filter(|(side, _)| *side != Side::Same) {
                let line = line.trim_end_matches(['\r', '\n']);
                lines.push(format!("{}{line}", sign(side)));
            }
        }
        out += &lines.join("\n");
        out.push('\n');
        list.push(json!({"file": path, "lines": lines}));
    }
    if args.has("--json") {
        return Ok(Answer::json(&json!({"ok": 1, "list": list})));
    }
    Ok(Answer::text(if out.is_empty() { "変更なし".into() } else { out.trim_end().to_owned() }))
}
