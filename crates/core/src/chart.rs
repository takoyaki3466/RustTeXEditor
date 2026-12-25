//! フローチャートを文書に入れる。使える大きさを調べ、収まらなければ直し方を出す。

use std::collections::BTreeMap;

use crate::diagnostics::{Diagnostic, Origin};
use crate::document::Edit;
use crate::figure;
use crate::fixes::{Context, Fix, caption_above};
use crate::flow::{self, Flow, Limit, Remedy, Style};
use crate::index::{Index, Span};
use crate::project::Project;
use crate::rules::{Action, Severity};

pub const RULE: &str = "tall-figure";
/// 1pt の長さ（mm）。
const POINT: f32 = 0.351_46;
/// 見積もりの誤差に備えて残す高さ。
const SPARE: f32 = 1.;

/// 本文の幅と高さ（mm）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Area {
    pub width: f32,
    pub height: f32,
    /// 組んで測ったもの。違えば用紙からの見積もり。
    pub certain: bool,
}

/// 本文の大きさを、記録に出させる命令。
pub const MEASURE: &str = r"\typeout{TE-AREA \the\columnwidth\space\the\textheight}";

/// `MEASURE` が記録に書いた大きさ。
pub fn measured(log: &str) -> Option<Area> {
    let line = log.lines().find_map(|line| line.trim().strip_prefix("TE-AREA "))?;
    let (width, height) = line.split_once(' ')?;
    let read = |text: &str| Some(text.trim().strip_suffix("pt")?.parse::<f32>().ok()? * POINT);
    Some(Area { width: read(width)?, height: read(height)?, certain: true })
}

fn length(text: &str) -> Option<f32> {
    let text = text.trim();
    let split = text.find(|c: char| c.is_ascii_alphabetic())?;
    let value: f32 = text[..split].trim().parse().ok()?;
    Some(match text[split..].trim_start_matches("true") {
        "mm" => value,
        "cm" => value * 10.,
        "in" => value * 25.4,
        "pt" => value * POINT,
        _ => return None,
    })
}

/// 用紙と余白の指定からの見積もり。
pub fn guess(project: &Project) -> Area {
    let mut words: Vec<String> = Vec::new();
    for path in project.reachable().into_iter().chain(project.styles()) {
        let (Some(document), Some(index)) = (project.document(&path), project.index(&path)) else {
            continue;
        };
        let text = document.text();
        let geometry = index.packages.iter().filter(|package| package.name == "geometry");
        let spans = geometry.map(|package| package.span.clone());
        let class = index.class.as_ref().map(|class| class.span.clone());
        for span in spans.chain(class) {
            words.extend(text[span].split(['[', ']', '{', '}', ',']).map(|w| w.trim().to_owned()));
        }
        if let Some((_, rest)) = text.split_once("\\geometry{")
            && let Some((inside, _)) = rest.split_once('}')
        {
            words.extend(inside.split(',').map(|word| word.trim().to_owned()));
        }
    }
    let has = |name: &str| words.iter().any(|word| word == name);
    let get = |name: &str| {
        words.iter().rev().find_map(|word| {
            let (key, value) = word.split_once('=')?;
            (key.trim() == name).then(|| length(value)).flatten()
        })
    };
    let papers = [
        ("b5paper", (182., 257.)),
        ("b5j", (182., 257.)),
        ("a5paper", (148., 210.)),
        ("letterpaper", (215.9, 279.4)),
        ("a3paper", (297., 420.)),
    ];
    let paper = papers.iter().find(|(name, _)| has(name)).map_or((210., 297.), |(_, size)| *size);
    let side = |a: &str, b: &str, ratio: f32| {
        let margin = |name: &str| get(name).or_else(|| get("margin"));
        margin(a).or_else(|| margin(b)).unwrap_or(ratio)
            + margin(b).or_else(|| margin(a)).unwrap_or(ratio)
    };
    let two = if has("twocolumn") { 0.48 } else { 1. };
    let width = get("textwidth").unwrap_or(paper.0 - side("left", "right", paper.0 * 0.12));
    let height = get("textheight").unwrap_or(paper.1 - side("top", "bottom", paper.1 * 0.12));
    Area { width: width.max(20.) * two, height: height.max(20.), certain: false }
}

/// 題を除いて、図に使える大きさ。
pub fn limit(area: Area, caption: &str) -> Limit {
    let lines = ((caption.chars().count() as f32 + 4.) * 3.5 / area.width).ceil();
    Limit { width: area.width, height: area.height - 3.6 - 6. * lines - SPARE }
}

/// テンプレートで、この命令が禁じられているか。
fn is_banned(context: &Context<'_>, names: &[&str]) -> bool {
    context.profile.active(context.facts).any(|rule| {
        matches!(&rule.action, Action::ForbidCommand { command, .. }
            if names.contains(&command.trim_start_matches('\\')))
    })
}

/// 図を縮めてよいか。
pub fn may_shrink(context: &Context<'_>) -> bool {
    !is_banned(context, &["scalebox", "resizebox"])
}

const LIBRARIES: [&str; 3] = ["positioning", "shapes.geometric", "arrows.meta"];

/// TikZ と、使うライブラリを、足りない分だけ読み込む。
pub fn load(context: &Context<'_>, edits: &mut BTreeMap<String, Vec<Edit>>) -> Result<(), String> {
    if is_banned(context, &["tikz", "tikzpicture", "usetikzlibrary"]) {
        return Err("テンプレートが TikZ を禁じています".into());
    }
    let project = context.project;
    let mut lines = Vec::new();
    let known = |name: &str| context.facts.packages.contains(name);
    let mut texts = Vec::new();
    for path in project.reachable().into_iter().chain(project.styles()) {
        texts.extend(project.document(&path).map(|document| document.text()));
    }
    if !known("tikz") {
        let old = matches!(context.facts.engine.as_deref(), Some("platex" | "uplatex"));
        if old && !texts.iter().any(|text| has_driver(text)) {
            // これがないと、dvips 用の図になって正しく出ない。
            lines.push("\\def\\pgfsysdriver{pgfsys-dvipdfmx.def}".to_owned());
        }
        lines.push("\\usepackage{tikz}".to_owned());
    }
    let used: Vec<String> = texts.iter().map(|text| uncommented(text)).collect();
    let loaded: Vec<&str> = used
        .iter()
        .flat_map(|text| text.split("\\usetikzlibrary{").skip(1))
        .filter_map(|rest| rest.split_once('}'))
        .flat_map(|(names, _)| names.split(',').map(str::trim))
        .collect();
    let missing: Vec<&str> =
        LIBRARIES.into_iter().filter(|library| !loaded.contains(library)).collect();
    if !missing.is_empty() {
        lines.push(format!("\\usetikzlibrary{{{}}}", missing.join(", ")));
    }
    if lines.is_empty() {
        return Ok(());
    }
    if is_banned(context, &["usepackage"]) {
        return Err("テンプレートがパッケージの追加を禁じています".into());
    }
    let failed = || "最初に読むファイルに tikz を足せません".to_owned();
    let root = project.root().ok_or_else(failed)?;
    let mut added = BTreeMap::new();
    // 置く場所は、ほかのパッケージと同じ決め方にする。
    let place = "te-tikz-place";
    let document = project.document(root).ok_or_else(failed)?;
    if !context.add_package(&mut added, place) {
        return Err(failed());
    }
    for edit in added.values_mut().flatten() {
        edit.text =
            edit.text.replace(&format!("\\usepackage{{{place}}}"), &lines.join(document.newline()));
    }
    for (path, new) in added {
        edits.entry(path).or_default().extend(new);
    }
    Ok(())
}

/// `%` から行の終わりまでを除いたもの。
fn uncommented(text: &str) -> String {
    let mut kept = String::with_capacity(text.len());
    for line in text.lines() {
        let mut escaped = false;
        let end = line.find(|c| {
            let comment = c == '%' && !escaped;
            escaped = c == '\\' && !escaped;
            comment
        });
        kept.push_str(&line[..end.unwrap_or(line.len())]);
        kept.push('\n');
    }
    kept
}

/// 文書クラスか graphicx に、dvipdfmx の指定があるか。
fn has_driver(text: &str) -> bool {
    text.lines().any(|line| {
        let line = line.split('%').next().unwrap_or("");
        line.contains("dvipdfmx") || line.contains("\\pgfsysdriver")
    })
}

/// 図の外枠。
struct Frame<'a> {
    name: &'a str,
    option: &'a str,
    above: bool,
    newline: &'a str,
}

fn framed(frame: &Frame<'_>, flow: &Flow, style: Style, caption: &str, label: &str) -> String {
    let Frame { name, option, above, newline } = frame;
    let picture = format!("{}{newline}", flow::write(flow, style, "  ", newline));
    let caption = format!("  \\caption{{{caption}}}\\label{{{label}}}{newline}");
    let (first, second) = if *above { (caption, picture) } else { (picture, caption) };
    let option = if option.is_empty() { String::new() } else { format!("[{option}]") };
    format!(
        "\\begin{{{name}}}{option}{newline}  \\centering{newline}{first}{second}\\end{{{name}}}{newline}"
    )
}

/// 文書に入れるもの。分けた図は2つ。
pub struct Drawn<'a> {
    pub flows: &'a [Flow],
    pub style: Style,
}

fn labels(project: &Project) -> Vec<String> {
    let indexes = project.files.keys().filter_map(|path| project.index(path));
    indexes.flat_map(|i| i.labels.iter().map(|l| l.name.clone()).collect::<Vec<_>>()).collect()
}

/// 新しい図のソース。
pub fn create(
    context: &Context<'_>,
    drawn: &Drawn<'_>,
    caption: &str,
    option: &str,
    newline: &str,
) -> String {
    let above = caption_above(context.profile, context.facts, "figure", false);
    let frame = Frame { name: "figure", option, above, newline };
    let mut used = labels(context.project);
    let mut text = String::new();
    for (number, flow) in drawn.flows.iter().enumerate() {
        let label = figure::free_label("fig", "flow", &used);
        let caption =
            if number == 0 { caption.to_owned() } else { format!("{caption}（続き）") };
        text += &framed(&frame, flow, drawn.style, &caption, &label);
        used.push(label);
    }
    text
}

/// ソースにある図を書き換える。`span` は印から `\end{tikzpicture}` まで。
pub fn replace(
    project: &Project,
    file: &str,
    span: &Span,
    drawn: &Drawn<'_>,
) -> Result<Vec<Edit>, &'static str> {
    const LOST: &str = "図がソースからなくなりました";
    let (document, index) = (project.document(file).ok_or(LOST)?, project.index(file).ok_or(LOST)?);
    let (text, newline) = (document.text(), document.newline());
    let line = text[..span.start].rfind('\n').map_or(0, |at| at + 1);
    let lead = &text[line..span.start];
    let indent = if lead.trim().is_empty() { lead } else { "" };
    let first = drawn.flows.first().ok_or(LOST)?;
    let written = flow::write(first, drawn.style, indent, newline);
    let mut edits = Vec::new();
    if text[span.clone()] != *written.trim_start() {
        edits.push(Edit::new(span.clone(), written.trim_start()));
    }
    if let Some(second) = drawn.flows.get(1) {
        let float = index
            .ancestor(index.environment_at(span.start), |name| name.starts_with("figure"))
            .ok_or("図の中にないため、分けられません")?;
        let environment = &index.environments[float];
        let caption = index.captions.iter().find(|call| call.environment == Some(float));
        let title = caption.and_then(|call| call.required(0));
        let title = title.map_or("", |argument| &text[argument.span.clone()]);
        let above = caption.is_some_and(|call| call.span.start < span.start);
        let option = environment.arguments.iter().find(|argument| argument.optional);
        let option = option.map_or("", |argument| &text[argument.span.clone()]);
        let old = index.labels.iter().find(|label| {
            environment.span.start <= label.span.start && label.span.end <= environment.span.end
        });
        let name = old
            .map_or("flow", |label| label.name.strip_prefix("fig:").unwrap_or(label.name.as_str()));
        let label = figure::free_label("fig", name, &labels(project));
        let frame = Frame { name: &environment.name, option, above, newline };
        let more = framed(&frame, second, drawn.style, &format!("{title}（続き）"), &label);
        let more = more.trim_end();
        edits.push(Edit::insert(environment.span.end, format!("{newline}{newline}{more}")));
    }
    Ok(edits)
}

/// 直し方を加えた後にも、手順と矢印がすべて残るか。
pub fn is_whole(flow: &Flow, remedy: &Remedy) -> bool {
    let written: Vec<String> =
        remedy.flows.iter().map(|part| flow::write(part, remedy.style, "", "\n")).collect();
    flow::is_whole(flow, remedy, &written)
}

/// 図の中の、描いた絵。
struct Picture {
    /// 図の環境。図の中になければ `tikzpicture`。
    whole: Span,
    /// `tikzpicture` の範囲。
    drawing: Span,
    /// この画面で作った図の範囲。
    own: Option<Span>,
    caption: String,
}

fn pictures(text: &str, index: &Index) -> Vec<Picture> {
    let drawings = index.environments.iter().enumerate().filter(|(_, e)| e.name == "tikzpicture");
    drawings
        .map(|(number, drawing)| {
            let float = index.ancestor(Some(number), |name| name.starts_with("figure"));
            let caption = index
                .captions
                .iter()
                .find(|call| float.is_some() && call.environment == float)
                .and_then(|call| call.required(0))
                .map_or(String::new(), |argument| text[argument.span.clone()].to_owned());
            Picture {
                whole: index.environments[float.unwrap_or(number)].span.clone(),
                drawing: drawing.span.clone(),
                own: flow::locate(text, &drawing.span),
                caption,
            }
        })
        .collect()
}

/// `at` にある、この画面で作った図の範囲。
pub fn at(text: &str, index: &Index, at: usize) -> Option<Span> {
    let found = pictures(text, index).into_iter().filter(|p| {
        p.whole.start <= at && at <= p.whole.end || p.own.as_ref().is_some_and(|o| o.contains(&at))
    });
    let mut own = found.filter_map(|picture| picture.own);
    let first = own.next()?;
    // 1つの図に2つあれば、カーソルのあるほう。
    Some(own.find(|span| span.contains(&at)).unwrap_or(first))
}

/// 図の題。
pub fn caption_of(text: &str, index: &Index, span: &Span) -> String {
    let found = pictures(text, index).into_iter().find(|p| p.own.as_ref() == Some(span));
    found.map_or(String::new(), |picture| picture.caption)
}

pub fn excess(over: f32) -> String {
    format!("{:.0}mm", over.max(1.))
}

/// 組む前にわかる、下へのはみ出し。
pub fn check(project: &Project, area: Option<Area>) -> Vec<Diagnostic> {
    let mut found = Vec::new();
    let mut known = area;
    for path in project.reachable() {
        let (Some(document), Some(index)) = (project.document(&path), project.index(&path)) else {
            continue;
        };
        let text = document.text();
        for picture in pictures(text, &index) {
            let Some(own) = picture.own else { continue };
            let Ok(read) = flow::read(&text[own.clone()]) else { continue };
            let area = *known.get_or_insert_with(|| guess(project));
            let (_, height) = flow::layout(&read.flow, read.style).size();
            let over = height - limit(area, &picture.caption).height;
            if over > 0. {
                found.push(Diagnostic {
                    rule: RULE.into(),
                    severity: Severity::Warning,
                    origin: Origin::Static,
                    certain: false,
                    message: format!("図が下に {} はみ出す可能性があります", excess(over)),
                    detail: String::new(),
                    line: Some(document.line_of(picture.whole.start)),
                    file: Some(path.clone()),
                    span: Some(picture.whole),
                    log_line: None,
                });
            }
        }
    }
    found
}

/// 記録にある縦のはみ出しと、図の場所。`line` は1から数えた行。
pub fn tall_at(project: &Project, file: &str, line: usize) -> Option<Span> {
    let (document, index) = (project.document(file)?, project.index(file)?);
    pictures(document.text(), &index).into_iter().map(|picture| picture.whole).find(|span| {
        let (first, last) = (document.line_of(span.start) + 1, document.line_of(span.end) + 1);
        (first..=last + 1).contains(&line)
    })
}

/// 場所のわからない縦のはみ出し。ページより高そうな図が1つだけなら、それとみなす。
pub fn only_tall(project: &Project, area: Option<Area>) -> Option<(String, Span)> {
    let mut found = check(project, area).into_iter();
    let first = found.next()?;
    found.next().is_none().then_some((first.file?, first.span?))
}

/// 記録の文にある、越えた長さ（mm）。
pub fn over(detail: &str) -> Option<f32> {
    let end = detail.find("pt")?;
    let start = detail[..end].rfind(|c: char| !(c.is_ascii_digit() || c == '.'))? + 1;
    Some(detail[start..end].parse::<f32>().ok()? * POINT)
}

/// 下にはみ出す図の直し方。
pub fn fixes(context: &Context<'_>, found: &Diagnostic) -> Vec<Fix> {
    let project = context.project;
    let (Some(file), Some(span)) = (found.file.as_deref(), found.span.as_ref()) else {
        return Vec::new();
    };
    let (Some(document), Some(index)) = (project.document(file), project.index(file)) else {
        return Vec::new();
    };
    let text = document.text();
    let near = |p: &Picture| p.whole.start <= span.start && span.start <= p.whole.end;
    // 1つの図に絵がいくつかあれば、いちばん高いもの。
    let height = |p: &Picture| {
        let read = p.own.as_ref().and_then(|own| flow::read(&text[own.clone()]).ok());
        read.map_or(0., |read| flow::layout(&read.flow, read.style).size().1)
    };
    let mut near: Vec<Picture> = pictures(text, &index).into_iter().filter(near).collect();
    near.sort_by(|a, b| height(b).total_cmp(&height(a)));
    let Some(picture) = near.into_iter().next() else { return Vec::new() };
    let area = context.area.unwrap_or_else(|| guess(project));
    let mut room = limit(area, &picture.caption);
    let over = over(&found.detail);
    let shrink = may_shrink(context);
    let fix = |label: String, risk: String, edits: Vec<Edit>| Fix {
        label,
        risk,
        edits: BTreeMap::from([(file.to_owned(), edits)]),
        package: None,
        safe: false,
    };
    let read = picture.own.as_ref().and_then(|own| flow::read(&text[own.clone()]).ok());
    if let Some((own, read)) = picture.own.as_ref().zip(read) {
        if let Some(over) = over {
            // 見積もりより高く組まれていたら、その分だけ余計に詰める。
            let (_, height) = flow::layout(&read.flow, read.style).size();
            room.height = room.height.min(height - over - SPARE);
        }
        return flow::remedies(&read.flow, room, shrink, true)
            .into_iter()
            .filter(|remedy| is_whole(&read.flow, remedy))
            .filter_map(|remedy| {
                let drawn = Drawn { flows: &remedy.flows, style: remedy.style };
                let edits = replace(project, file, own, &drawn).ok()?;
                Some(fix(remedy.label, remedy.risk, edits))
            })
            .collect();
    }
    // 手書きの図は、全体を縮めるだけ。
    let Some(over) = over.filter(|_| shrink) else { return Vec::new() };
    let scale = (room.height / (room.height + over + SPARE) * 100.).floor() / 100.;
    if scale * flow::FONT < 6. {
        return Vec::new();
    }
    let size = scale * flow::FONT;
    let risk = if size < 8. {
        format!("文字が小さくなります（{size:.1}pt）")
    } else {
        String::new()
    };
    let edits = vec![
        Edit::insert(
            picture.drawing.start,
            format!("\\scalebox{{{scale}}}{{%{}", document.newline()),
        ),
        Edit::insert(picture.drawing.end, "}"),
    ];
    vec![fix("全体を縮める".into(), risk, edits)]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow::Shape;
    use crate::project::tests::Folder;
    use crate::rules::Profile;

    fn tall(count: usize) -> Flow {
        let mut flow = Flow::new();
        for at in 1..=count {
            flow.insert(at, Shape::Process);
            flow.steps[at].text = format!("手順{at}");
        }
        flow
    }

    #[test]
    fn コメントの中の読み込みは数えない() {
        assert_eq!(uncommented("a % b\n50\\% c % d\n\\\\% e"), "a \n50\\% c \n\\\\\n");
        let text = "\\documentclass{ltjsarticle}\n\\usepackage{tikz}\n% \\usetikzlibrary{positioning, shapes.geometric, arrows.meta}\n\\begin{document}\n\\end{document}\n";
        let mut edits = BTreeMap::new();
        with(text, "lualatex", |context| load(context, &mut edits)).unwrap();
        assert!(edits["main.tex"][0].text.contains("\\usetikzlibrary{positioning"));
    }

    #[test]
    fn 一つの図に絵が二つあれば_高いほうを直す() {
        let (low, high) = (tall(2), tall(20));
        let style = Style::default();
        let text = format!(
            "\\documentclass{{ltjsarticle}}\n\\begin{{document}}\n\\begin{{figure}}\n{}\n{}\n\\end{{figure}}\n\\end{{document}}\n",
            flow::write(&low, style, "", "\n"),
            flow::write(&high, style, "", "\n"),
        );
        let second = text.rfind("% RustTexEditor").unwrap();
        with(&text, "lualatex", |context| {
            let found = check(context.project, None);
            assert_eq!(found.len(), 1);
            let fixes = fixes(context, &found[0]);
            assert!(!fixes.is_empty());
            let edits = fixes.iter().flat_map(|fix| &fix.edits["main.tex"]);
            assert!(edits.into_iter().all(|edit| edit.range.start >= second));
        });
    }

    #[test]
    fn 手順をすべて消した図は読まない() {
        let written = flow::write(&tall(1), Style::default(), "", "\n");
        let bare: Vec<&str> = written
            .lines()
            .filter(|l| !l.trim().starts_with("\\node[") && !l.trim().starts_with("\\draw[->]"))
            .collect();
        assert!(flow::read(&bare.join("\n")).is_err());
    }

    fn with<T>(text: &str, engine: &str, run: impl FnOnce(&Context<'_>) -> T) -> T {
        let folder = Folder::new(&[("main.tex", text.as_bytes())]);
        let project = Project::open(&folder.0.join("main.tex")).unwrap();
        let facts = crate::diagnostics::facts(&project, Some(engine));
        let profile = Profile::default();
        run(&Context {
            project: &project,
            profile: &profile,
            facts: &facts,
            original: &|_| None,
            area: None,
        })
    }

    #[test]
    fn sizes_are_read_and_guessed() {
        let area = measured("x\nTE-AREA 455.24411pt 640.0pt\n").unwrap();
        assert!((area.width - 160.).abs() < 0.1 && (area.height - 224.9).abs() < 0.1, "{area:?}");
        let text = "\\documentclass[b5paper]{jsarticle}\n\\usepackage[margin=20mm,top=3cm]{geometry}\n\\begin{document}\n\\end{document}\n";
        let area = with(text, "uplatex", |context| guess(context.project));
        assert_eq!((area.width, area.height, area.certain), (142., 207., false));
    }

    #[test]
    fn only_missing_parts_are_loaded() {
        let added = |head: &str, engine: &str| {
            let text = format!("{head}\n\\begin{{document}}\n\\end{{document}}\n");
            with(&text, engine, |context| {
                let mut edits = BTreeMap::new();
                load(context, &mut edits).unwrap();
                edits.into_values().flatten().map(|edit| edit.text).collect::<String>()
            })
        };
        let class = "\\documentclass{jsarticle}";
        let all =
            "\n\\usepackage{tikz}\n\\usetikzlibrary{positioning, shapes.geometric, arrows.meta}";
        assert_eq!(added(class, "lualatex"), all);
        let old = added(&format!("{class}\n\\usepackage{{graphicx}}"), "platex");
        assert_eq!(old, format!("\n\\def\\pgfsysdriver{{pgfsys-dvipdfmx.def}}{all}"));
        assert_eq!(added("\\documentclass[dvipdfmx]{jsarticle}", "platex"), all);
        let some = format!("{class}\n\\usepackage{{tikz}}\n\\usetikzlibrary{{arrows.meta}}");
        assert_eq!(added(&some, "platex"), "\n\\usetikzlibrary{positioning, shapes.geometric}");
    }

    #[test]
    fn tall_figures_are_found_and_split() {
        let flow = tall(20);
        let drawn = Drawn { flows: std::slice::from_ref(&flow), style: Style::default() };
        let empty = "\\documentclass{jsarticle}\n\\begin{document}\n\\end{document}\n";
        let figure = with(empty, "uplatex", |c| create(c, &drawn, "流れ", "htbp", "\n"));
        let text = empty.replace("\\end{document}", &format!("{figure}\\end{{document}}"));
        with(&text, "uplatex", |context| {
            let found = check(context.project, None);
            assert_eq!(found.len(), 1);
            let fixes = fixes(context, &found[0]);
            let split = fixes.iter().find(|fix| fix.label.contains("分ける")).unwrap();
            let preview = context.project.document("main.tex").unwrap();
            let made = preview.preview(&split.edits["main.tex"], 0..text.len()).unwrap().text;
            assert_eq!(made.matches("\\begin{figure}[htbp]").count(), 2, "{made}");
            assert!(made.contains("\\caption{流れ（続き）}\\label{fig:flow-2}"), "{made}");
        });
    }

    #[test]
    fn own_pictures_can_only_shrink() {
        let text = "\\documentclass{jsarticle}\n\\begin{document}\n\\begin{figure}\n\\begin{tikzpicture}\n\\end{tikzpicture}\n\\end{figure}\n\\end{document}\n";
        with(text, "uplatex", |context| {
            assert!(check(context.project, None).is_empty());
            let span = tall_at(context.project, "main.tex", 6).unwrap();
            let found = Diagnostic {
                rule: RULE.into(),
                severity: Severity::Warning,
                origin: Origin::Compile(1),
                certain: true,
                message: String::new(),
                detail: "Float too large for page by 100.0pt on input line 6.".into(),
                file: Some("main.tex".into()),
                span: Some(span),
                line: Some(2),
                log_line: None,
            };
            let fixes = fixes(context, &found);
            assert_eq!(fixes.len(), 1);
            assert!(fixes[0].edits["main.tex"][0].text.starts_with("\\scalebox{0.8"));
        });
    }
}
