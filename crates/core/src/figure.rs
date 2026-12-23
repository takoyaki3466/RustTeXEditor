//! 図。画像の大きさ・題との間隔・置き方を、対象のコマンドだけを書き換えて変える。

use std::collections::BTreeMap;

use std::ops::Range;

use crate::document::Edit;
use crate::index::{Call, Environment, Index, Span, is_code};
use crate::rules::{Action, Facts, Placement, Profile};
use crate::url::package_with;

/// 図の中身の種類。画像として扱えるのは `Image` だけ。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Content {
    Image,
    /// TikZ など、ソースで描いた図。
    Drawing,
    Code,
    /// 複数の素材を組み合わせたもの。
    Several,
    Other,
}

pub fn content(index: &Index, environment: &Environment) -> Content {
    let inside =
        |span: &Span| environment.body.start <= span.start && span.end <= environment.body.end;
    let images = index.images.iter().filter(|call| inside(&call.span)).count();
    let drawings = index
        .environments
        .iter()
        .filter(|e| {
            inside(&e.span) && matches!(e.name.as_str(), "tikzpicture" | "picture" | "circuitikz")
        })
        .count();
    let codes = index.environments.iter().filter(|e| inside(&e.span) && is_code(&e.name)).count()
        + index
            .inputs
            .iter()
            .filter(|call| inside(&call.span))
            .filter(|call| matches!(call.name.as_str(), "lstinputlisting" | "inputminted"))
            .count();
    match (images, drawings, codes) {
        (0, 0, 0) => Content::Other,
        (1, 0, 0) => Content::Image,
        (0, 1, 0) => Content::Drawing,
        (0, 0, 1) => Content::Code,
        _ => Content::Several,
    }
}

/// 画像の大きさの決め方。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Size {
    /// 本文の幅に対する割合（1.0 が幅いっぱい）。
    Relative(f32),
    Centimeters(f32),
    Scale(f32),
}

/// `key=value` の並び。順番と、知らない項目を保つ。
fn options(text: &str) -> Vec<(String, Option<String>)> {
    let mut found = Vec::new();
    let mut depth = 0;
    let mut start = 0;
    for (at, c) in text.char_indices().chain([(text.len(), ',')]) {
        match c {
            '{' => depth += 1,
            '}' => depth -= 1,
            ',' if depth <= 0 => {
                let part = text[start..at].trim();
                if !part.is_empty() {
                    found.push(match part.split_once('=') {
                        Some((key, value)) => {
                            (key.trim().to_owned(), Some(value.trim().to_owned()))
                        }
                        None => (part.to_owned(), None),
                    });
                }
                start = at + 1;
            }
            _ => {}
        }
    }
    found
}

const WIDTHS: &[&str] = &["\\linewidth", "\\textwidth", "\\columnwidth", "\\hsize"];

/// いまの大きさ。読み取れない書き方なら `None`。
pub fn size(text: &str, image: &Call) -> Option<Size> {
    let list = options(&text[image.optional()?.span.clone()]);
    let get = |key: &str| list.iter().find(|(k, _)| k == key).and_then(|(_, v)| v.clone());
    if let Some(width) = get("width") {
        if let Some(unit) = WIDTHS.iter().find(|unit| width.ends_with(**unit)) {
            let number = width[..width.len() - unit.len()].trim();
            return if number.is_empty() { Some(1.) } else { number.parse().ok() }
                .map(Size::Relative);
        }
        let split = width.find(|c: char| c.is_ascii_alphabetic())?;
        let number: f32 = width[..split].trim().parse().ok()?;
        return match &width[split..] {
            "cm" => Some(Size::Centimeters(number)),
            "mm" => Some(Size::Centimeters(number / 10.)),
            _ => None,
        };
    }
    get("scale")?.parse().ok().map(Size::Scale)
}

fn number(value: f32) -> String {
    let text = format!("{value:.2}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// 大きさを変える。`keep` は縦横比を保つ。高さの指定は、保つときだけ外す。
pub fn resize(text: &str, image: &Call, size: Size, keep: bool) -> Edit {
    let existing = image.optional();
    let mut list = existing.map(|o| options(&text[o.span.clone()])).unwrap_or_default();
    let unit = list
        .iter()
        .find(|(key, _)| key == "width")
        .and_then(|(_, value)| {
            WIDTHS.iter().find(|unit| value.as_deref().is_some_and(|v| v.ends_with(**unit)))
        })
        .unwrap_or(&"\\linewidth");
    let (key, value) = match size {
        Size::Relative(ratio) => ("width", format!("{}{unit}", number(ratio))),
        Size::Centimeters(length) => ("width", format!("{}cm", number(length))),
        Size::Scale(ratio) => ("scale", number(ratio)),
    };
    let at = list.iter().position(|(k, _)| matches!(k.as_str(), "width" | "scale"));
    list.retain(|(k, _)| {
        !matches!(k.as_str(), "width" | "scale")
            && !(keep && matches!(k.as_str(), "height" | "totalheight"))
    });
    list.insert(at.unwrap_or(0).min(list.len()), (key.to_owned(), Some(value)));
    let body = list
        .into_iter()
        .map(|(key, value)| value.map_or(key.clone(), |value| format!("{key}={value}")))
        .collect::<Vec<_>>()
        .join(",");
    match existing {
        Some(option) => Edit::new(option.span.clone(), body),
        None => {
            let argument =
                image.required(0).map_or(image.span.end, |argument| argument.outer().start);
            Edit::insert(argument, format!("[{body}]"))
        }
    }
}

/// 画像ファイルの大きさ（画素）。PNG と JPEG だけ。
pub fn pixels(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        let number = |at: usize| Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
        return Some((number(16)?, number(20)?));
    }
    if !bytes.starts_with(b"\xff\xd8") {
        return None;
    }
    let mut at = 2;
    loop {
        while *bytes.get(at)? == 0xff && *bytes.get(at + 1)? == 0xff {
            at += 1;
        }
        let marker = *bytes.get(at + 1)?;
        let length = usize::from(u16::from_be_bytes(bytes.get(at + 2..at + 4)?.try_into().ok()?));
        if matches!(marker, 0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf) {
            let number = |at: usize| {
                Some(u32::from(u16::from_be_bytes(bytes.get(at..at + 2)?.try_into().ok()?)))
            };
            return Some((number(at + 7)?, number(at + 5)?));
        }
        if bytes.get(at)? != &0xff || length < 2 {
            return None;
        }
        at += 2 + length;
    }
}

/// 新しい図。題は、テンプレートが上と決めていなければ下に置く。
pub fn insert(
    path: &str,
    caption: &str,
    label: &str,
    above: bool,
    option: &str,
    newline: &str,
) -> String {
    let image = format!("  \\includegraphics[width=0.8\\linewidth]{{{path}}}{newline}");
    let caption = format!("  \\caption{{{caption}}}\\label{{{label}}}{newline}");
    let (first, second) = if above { (caption, image) } else { (image, caption) };
    let option = if option.is_empty() { String::new() } else { format!("[{option}]") };
    format!(
        "\\begin{{figure}}{option}{newline}  \\centering{newline}{first}{second}\\end{{figure}}{newline}"
    )
}

/// ファイル名から作った、まだ使われていないラベル。
pub fn free_label(prefix: &str, name: &str, used: &[String]) -> String {
    let stem = name.rsplit('/').next().unwrap_or(name);
    let stem = stem.rsplit_once('.').map_or(stem, |(stem, _)| stem);
    let stem: String =
        stem.chars().map(|c| if c.is_alphanumeric() || c == '-' { c } else { '-' }).collect();
    let first = format!("{prefix}:{stem}");
    let mut label = first.clone();
    let mut next = 2;
    while used.contains(&label) {
        label = format!("{first}-{next}");
        next += 1;
    }
    label
}

// ---- 題との間隔 ----

/// 題の上下の間隔（pt）。この図表の中で決めているときだけ返す。
pub fn spacing(text: &str, index: &Index, environment: usize) -> Option<(f32, f32)> {
    if let Some(call) = local_setup(index, environment) {
        let list = options(&text[call.required(0)?.span.clone()]);
        let get = |key: &str| {
            list.iter()
                .find(|(k, _)| k == key)
                .and_then(|(_, v)| v.as_deref()?.strip_suffix("pt")?.trim().parse().ok())
        };
        return Some((get("aboveskip").unwrap_or(10.), get("belowskip").unwrap_or(0.)));
    }
    let [above, below] = LENGTHS.map(|name| Some(local_length(text, index, environment, name)?.1));
    (above.is_some() || below.is_some()).then(|| (above.unwrap_or(10.), below.unwrap_or(0.)))
}

const LENGTHS: [&str; 2] = ["abovecaptionskip", "belowcaptionskip"];

/// 図表の中の `\setlength{\名前}{…}` の値の場所と、pt の値。
fn local_length(
    text: &str,
    index: &Index,
    environment: usize,
    name: &str,
) -> Option<(Range<usize>, f32)> {
    let body = index.environments[environment].body.clone();
    let head = format!("\\setlength{{\\{name}}}{{");
    let start = body.start + text[body.clone()].find(&head)? + head.len();
    let line = text[..start].rfind('\n').map_or(0, |at| at + 1);
    if text[line..start].contains('%') {
        return None;
    }
    let end = start + text[start..body.end].find('}')?;
    let value = text[start..end].trim().strip_suffix("pt")?.trim().parse().ok()?;
    Some((start..end, value))
}

fn local_setup(index: &Index, environment: usize) -> Option<&Call> {
    index
        .settings
        .iter()
        .find(|call| call.name == "captionsetup" && call.environment == Some(environment))
}

/// 間隔を変える。文書全体の設定には触れず、この図表の中だけに書く。
///
/// caption パッケージは、読み込むだけで題の形が変わる。文書が使っていなければ、足さない。
pub fn set_spacing(
    text: &str,
    index: &Index,
    environment: usize,
    (above, below): (f32, f32),
    caption: bool,
    newline: &str,
) -> Vec<Edit> {
    let values = [("aboveskip", above), ("belowskip", below)];
    if let Some(argument) = local_setup(index, environment).and_then(|call| call.required(0)) {
        let mut list = options(&text[argument.span.clone()]);
        for (key, value) in values {
            let value = Some(format!("{}pt", number(value)));
            match list.iter_mut().find(|(k, _)| k == key) {
                Some(item) => item.1 = value,
                None => list.push((key.to_owned(), value)),
            }
        }
        let body = list
            .into_iter()
            .map(|(key, value)| value.map_or(key.clone(), |value| format!("{key}={value}")))
            .collect::<Vec<_>>()
            .join(",");
        return vec![Edit::new(argument.span.clone(), body)];
    }
    let start = index.environments[environment].body.start;
    if caption {
        let body = values.map(|(key, value)| format!("{key}={}pt", number(value))).join(",");
        return vec![Edit::insert(start, format!("{newline}  \\captionsetup{{{body}}}"))];
    }
    let mut added = String::new();
    let mut edits = Vec::new();
    for (name, value) in LENGTHS.into_iter().zip([above, below]) {
        match local_length(text, index, environment, name) {
            Some((span, _)) => edits.push(Edit::new(span, format!("{}pt", number(value)))),
            None => {
                added += &format!("{newline}  \\setlength{{\\{name}}}{{{}pt}}", number(value));
            }
        }
    }
    if !added.is_empty() {
        edits.insert(0, Edit::insert(start, added));
    }
    edits
}

// ---- 置き方 ----

/// テンプレートが許した置き方。宣言がなければ、標準のものだけ。
pub fn placements(
    profile: &Profile,
    facts: &Facts,
) -> BTreeMap<Placement, (String, Option<String>)> {
    let mut found = BTreeMap::from([(Placement::Near, ("htbp".to_owned(), None))]);
    for rule in profile.active(facts) {
        if let Action::PlaceFloat { method, option, package } = &rule.action {
            found.insert(*method, (option.clone(), package.clone()));
        }
    }
    // テンプレートを使わない文書では、どの置き方も選べる。
    if profile.active(facts).next().is_none() {
        let extra = [(Placement::Fixed, "H", "float"), (Placement::Barrier, "htbp", "placeins")];
        for (method, option, package) in extra {
            found.insert(method, (option.to_owned(), Some(package.to_owned())));
        }
    }
    found
}

/// 置き方を変える編集。`(図表のファイルの編集, 読み込みを足す編集)`
pub fn place(
    text: &str,
    index: &Index,
    environment: usize,
    method: Placement,
    (option, _): &(String, Option<String>),
    newline: &str,
) -> Vec<Edit> {
    let target = &index.environments[environment];
    let mut edits = Vec::new();
    if method == Placement::Barrier {
        // 図表の後ろに境界を置き、後の節へ流れないようにする。
        let after = &text[target.span.end..];
        if !after.trim_start().starts_with("\\FloatBarrier") {
            edits.push(Edit::insert(target.span.end, format!("{newline}\\FloatBarrier")));
        }
        return edits;
    }
    match target.arguments.iter().find(|argument| argument.optional) {
        Some(argument) => edits.push(Edit::new(argument.span.clone(), option.clone())),
        None => edits.push(Edit::insert(target.body.start, format!("[{option}]"))),
    }
    edits
}

/// ルート文書に、必要なパッケージの読み込みを足す。
pub fn needs(text: &str, index: &Index, package: Option<&str>, newline: &str) -> Option<Edit> {
    package_with(text, index, package?, "", newline)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Document;
    use crate::index::Syntax;

    fn parse(text: &str) -> (Document, Index) {
        let document = Document::from_text(text);
        let index = Index::build(&document, &Syntax::default());
        (document, index)
    }

    fn resized(text: &str, to: Size, keep: bool) -> String {
        let (mut document, index) = parse(text);
        let edit = resize(text, &index.images[0], to, keep);
        document.apply(vec![edit], "x").unwrap();
        document.text().to_owned()
    }

    #[test]
    fn reads_and_changes_sizes() {
        let cases = [
            (r"\includegraphics[width=0.5\linewidth]{a}", Some(Size::Relative(0.5))),
            (r"\includegraphics[width=\textwidth]{a}", Some(Size::Relative(1.))),
            (r"\includegraphics[width=30mm]{a}", Some(Size::Centimeters(3.))),
            (r"\includegraphics[keepaspectratio, scale=0.3]{a}", Some(Size::Scale(0.3))),
            (r"\includegraphics[width=\mywidth]{a}", None),
            (r"\includegraphics{a}", None),
        ];
        for (text, expected) in cases {
            let (_, index) = parse(text);
            assert_eq!(size(text, &index.images[0]), expected, "{text}");
        }
        assert_eq!(
            resized(
                r"\includegraphics[trim={0 1 2 3},clip,width=0.5\textwidth,height=3cm]{a}",
                Size::Relative(0.75),
                true
            ),
            r"\includegraphics[trim={0 1 2 3},clip,width=0.75\textwidth]{a}"
        );
        assert_eq!(
            resized(
                r"\includegraphics[keepaspectratio, scale=0.3]{a}",
                Size::Centimeters(5.),
                true
            ),
            r"\includegraphics[keepaspectratio,width=5cm]{a}"
        );
        assert_eq!(
            resized(r"\includegraphics{a}", Size::Scale(0.5), true),
            r"\includegraphics[scale=0.5]{a}"
        );
    }

    #[test]
    fn kinds_of_figures_are_told_apart() {
        for (body, expected) in [
            (r"\includegraphics{a}", Content::Image),
            (r"\begin{tikzpicture}\end{tikzpicture}", Content::Drawing),
            (r"\includegraphics{a}\includegraphics{b}", Content::Several),
            (r"\lstinputlisting{a.c}", Content::Code),
            ("text", Content::Other),
        ] {
            let (_, index) = parse(&format!("\\begin{{figure}}{body}\\end{{figure}}"));
            assert_eq!(content(&index, &index.environments[0]), expected, "{body}");
        }
    }

    #[test]
    fn spacing_needs_no_package() {
        let text = "\\begin{figure}\n  \\caption{a}\n\\end{figure}\n";
        let (mut document, index) = parse(text);
        assert_eq!(spacing(text, &index, 0), None);
        document.apply(set_spacing(text, &index, 0, (4., 0.), false, "\n"), "x").unwrap();
        let once = document.text().to_owned();
        assert!(once.contains("\\setlength{\\abovecaptionskip}{4pt}"), "{once}");
        let (mut document, index) = parse(&once);
        assert_eq!(spacing(&once, &index, 0), Some((4., 0.)));
        document.apply(set_spacing(&once, &index, 0, (6., 1.), false, "\n"), "x").unwrap();
        assert_eq!(document.text().matches("setlength").count(), 2);
        assert!(document.text().contains("{6pt}") && document.text().contains("{1pt}"));
    }

    #[test]
    fn spacing_is_written_inside_the_figure() {
        let text = "\\begin{figure}[h]\n  \\caption{x}\n\\end{figure}\n";
        let (mut document, index) = parse(text);
        document.apply(set_spacing(text, &index, 0, (4., 2.5), true, "\n"), "x").unwrap();
        let once = document.text().to_owned();
        assert!(once.contains("[h]\n  \\captionsetup{aboveskip=4pt,belowskip=2.5pt}\n  \\caption"));
        let (mut document, index) = parse(&once);
        assert_eq!(spacing(&once, &index, 0), Some((4., 2.5)));
        document.apply(set_spacing(&once, &index, 0, (6., 0.), true, "\n"), "x").unwrap();
        assert!(document.text().contains("{aboveskip=6pt,belowskip=0pt}"));
        assert_eq!(document.text().matches("captionsetup").count(), 1);
    }

    #[test]
    fn placement_changes_only_the_option() {
        let text = "\\begin{figure}[htbp]\nx\n\\end{figure}\ny\n";
        let (mut document, index) = parse(text);
        let edits = place(text, &index, 0, Placement::Fixed, &("H".into(), None), "\n");
        document.apply(edits, "x").unwrap();
        assert_eq!(document.text(), text.replace("htbp", "H"));
        let edits = place(text, &index, 0, Placement::Barrier, &(String::new(), None), "\n");
        let (mut document, _) = parse(text);
        document.apply(edits, "x").unwrap();
        assert!(document.text().contains("\\end{figure}\n\\FloatBarrier\ny"));
    }

    #[test]
    fn image_dimensions() {
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        png.extend([0, 0, 2, 0, 0, 0, 1, 0]);
        assert_eq!(pixels(&png), Some((512, 256)));
        let jpeg = [0xff, 0xd8, 0xff, 0xe0, 0, 4, 0, 0, 0xff, 0xc0, 0, 11, 8, 0, 10, 0, 20, 1];
        assert_eq!(pixels(&jpeg), Some((20, 10)));
        assert_eq!(pixels(b"\xff\xd8\xff"), None);
        assert_eq!(pixels(b"%PDF"), None);
    }

    #[test]
    fn labels_do_not_collide() {
        assert_eq!(free_label("fig", "figure/グラフ 1.png", &[]), "fig:グラフ-1");
        assert_eq!(free_label("fig", "a.png", &["fig:a".into(), "fig:a-2".into()]), "fig:a-3");
    }
}
