//! 見出しと数式の編集。見出しの形はテンプレートのコマンドに任せる。

use crate::document::{Document, Edit};
use crate::index::{Index, Span, Syntax};

/// 引数の中に書いても、括弧や数式が壊れない文字か。
pub fn check_text(text: &str) -> Result<(), &'static str> {
    let index = Index::build(&Document::from_text(text), &Syntax::default());
    if !index.problems.is_empty() {
        return Err("括弧か数式が閉じていません");
    }
    if text.contains('\n') {
        return Err("改行は使えません");
    }
    let mut escaped = false;
    for c in text.chars() {
        if c == '%' && !escaped {
            return Err("「%」は「\\%」と書きます");
        }
        escaped = c == '\\' && !escaped;
    }
    Ok(())
}

pub fn rename(index: &Index, heading: usize, title: &str) -> Result<Edit, &'static str> {
    check_text(title)?;
    let heading = index.headings.get(heading).ok_or("見出しがありません")?;
    Ok(Edit::new(heading.title.clone(), title.trim()))
}

/// 見出しから、同じか上の階層の次の見出しの前まで。
pub fn section(text: &str, index: &Index, heading: usize) -> Span {
    let this = &index.headings[heading];
    let body = index.body(text.len());
    let end = index.headings[heading + 1..]
        .iter()
        .find(|next| next.level <= this.level)
        .map_or(body.end.max(this.span.end), |next| line_start(text, next.span.start));
    line_start(text, this.span.start).max(body.start.min(this.span.start))..end
}

fn line_start(text: &str, at: usize) -> usize {
    let start = text[..at].rfind('\n').map_or(0, |found| found + 1);
    // 同じ行の前に何かあるときは、そこまで含めない。
    if text[start..at].trim().is_empty() { start } else { at }
}

/// 新しい見出しを、`after` の節の後ろに加える。`None` なら本文の終わり。
pub fn insert(
    text: &str,
    index: &Index,
    after: Option<usize>,
    command: &str,
    title: &str,
    newline: &str,
) -> Result<Edit, &'static str> {
    check_text(title)?;
    let at = match after {
        Some(heading) => section(text, index, heading).end,
        None => index.body(text.len()).end,
    };
    // 参考文献は、最後の節の後ろに置いたままにする。
    let from = after.map_or(0, |heading| index.headings[heading].span.end);
    let at = index
        .environments
        .iter()
        .filter(|e| e.name == "thebibliography" && from <= e.span.start && e.span.end <= at)
        .map(|e| line_start(text, e.span.start))
        .min()
        .unwrap_or(at);
    let lead = if text[..at].ends_with('\n') || at == 0 { "" } else { newline };
    Ok(Edit::insert(at, format!("{lead}\\{command}{{{}}}{newline}{newline}", title.trim())))
}

/// 見出しだけを消す。中身は前の節に残る。
pub fn delete(text: &str, index: &Index, heading: usize) -> Edit {
    let span = &index.headings[heading].span;
    let start = line_start(text, span.start);
    let rest = &text[span.end..];
    let line = rest.find('\n').map_or(rest.len(), |at| at + 1);
    let end = if rest[..line].trim().is_empty() { span.end + line } else { span.end };
    Edit::new(start..end, "")
}

/// 見出しと、その下の見出しの階層を1つ動かす。
pub fn shift(
    index: &Index,
    syntax: &Syntax,
    heading: usize,
    deeper: bool,
) -> Result<Vec<Edit>, &'static str> {
    let first = index.headings.get(heading).ok_or("見出しがありません")?;
    let below = index.headings[heading + 1..].iter().take_while(|next| next.level > first.level);
    std::iter::once(first)
        .chain(below)
        .map(|heading| {
            let level =
                if deeper { heading.level.checked_add(1) } else { heading.level.checked_sub(1) };
            let command = level
                .and_then(|level| command_for(index, syntax, level))
                .ok_or("これより動かせる階層がありません")?;
            let start = heading.span.start + 1;
            Ok(Edit::new(start..start + heading.command.len(), command))
        })
        .collect()
}

/// その階層のコマンド。文書で使っているものを優先する。
pub fn command_for(index: &Index, syntax: &Syntax, level: u8) -> Option<String> {
    let used = index.headings.iter().find(|heading| heading.level == level);
    used.map(|heading| heading.command.clone()).or_else(|| {
        let mut names: Vec<&String> =
            syntax.headings.iter().filter(|(_, l)| **l == level).map(|(name, _)| name).collect();
        let standard = Syntax::default().headings;
        names.sort_by_key(|name| !standard.contains_key(*name));
        names.first().map(|name| (*name).clone())
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Formula {
    Inline,
    Display,
    Numbered,
    Aligned,
}

pub fn formula(kind: Formula, label: &str, newline: &str) -> String {
    let label = if label.is_empty() { String::new() } else { format!("\\label{{{label}}}") };
    match kind {
        Formula::Inline => "$x$".into(),
        Formula::Display => format!("\\[{newline}  x{newline}\\]{newline}"),
        Formula::Numbered => {
            format!("\\begin{{equation}}{label}{newline}  x{newline}\\end{{equation}}{newline}")
        }
        Formula::Aligned => format!(
            "\\begin{{align}}{label}{newline}  a &= b \\\\{newline}  c &= d{newline}\\end{{align}}{newline}"
        ),
    }
}

/// ラベルのない数式や図表に、ラベルを付ける。
pub fn add_label(index: &Index, environment: usize, label: &str) -> Result<Edit, &'static str> {
    if label.is_empty() || label.contains(['{', '}', '\\', '%', '#', ',', '\n']) {
        return Err("ラベルに使えない文字があります");
    }
    if index.labels.iter().any(|known| known.environment == Some(environment)) {
        return Err("ラベルはもう付いています");
    }
    // 図表では、題の番号に付くように題の後ろへ置く。
    let caption = index.captions.iter().find(|call| call.environment == Some(environment));
    let target = index.environments.get(environment).ok_or("変更する場所がありません")?;
    let at = caption.map_or(target.body.start, |caption| caption.span.end);
    Ok(Edit::insert(at, format!("\\label{{{label}}}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "\\begin{document}\n\\section{A}\na\n\\subsection{B}\nb\n\\section{C}\nc\n\\end{document}\n";

    fn run(edits: impl FnOnce(&str, &Index) -> Vec<Edit>) -> String {
        let mut document = Document::from_text(TEXT);
        let index = Index::build(&document, &Syntax::default());
        document.apply(edits(TEXT, &index), "x").unwrap();
        document.text().to_owned()
    }

    #[test]
    fn a_new_heading_goes_before_the_references() {
        let text = "\\section{a}\n本文\n\n\\begin{thebibliography}{9}\n\\end{thebibliography}\n";
        let document = crate::document::Document::new(
            text.into(),
            crate::encoding::Encoding::Utf8,
            Default::default(),
        );
        let index = Index::build(&document, &Syntax::default());
        for after in [Some(0), None] {
            let edit = insert(text, &index, after, "section", "b", "\n").unwrap();
            assert_eq!(edit.range.start, text.find("\\begin").unwrap());
        }
    }

    #[test]
    fn headings_change_in_place() {
        assert_eq!(run(|_, i| vec![rename(i, 1, "新").unwrap()]), TEXT.replace("{B}", "{新}"));
        assert_eq!(run(|t, i| vec![delete(t, i, 1)]), TEXT.replace("\\subsection{B}\n", ""));
        let added = run(|t, i| vec![insert(t, i, Some(0), "section", "新", "\n").unwrap()]);
        assert_eq!(added, TEXT.replace("\\section{C}", "\\section{新}\n\n\\section{C}"));
        let last = run(|t, i| vec![insert(t, i, None, "section", "末", "\n").unwrap()]);
        assert!(last.contains("c\n\\section{末}\n\n\\end{document}"));
    }

    #[test]
    fn shifting_moves_the_children_too() {
        let syntax = Syntax::default();
        let moved = run(|_, i| shift(i, &syntax, 0, true).unwrap());
        assert!(moved.contains("\\subsection{A}") && moved.contains("\\subsubsection{B}"));
        assert!(moved.contains("\\section{C}"));
    }

    #[test]
    fn broken_titles_are_refused() {
        for title in ["{", "$", "50%", "a\nb"] {
            assert!(check_text(title).is_err(), "{title}");
        }
        assert!(check_text("50\\% と $x$").is_ok());
    }

    #[test]
    fn labels_go_after_the_caption() {
        let text = "\\begin{figure}\\caption{x}\\end{figure}\\begin{equation}y\\end{equation}";
        let index = Index::build(&Document::from_text(text), &Syntax::default());
        assert_eq!(
            add_label(&index, 0, "a").unwrap().range.start,
            text.find("}\\end{f").unwrap() + 1
        );
        assert_eq!(add_label(&index, 1, "a").unwrap().range.start, text.find('y').unwrap());
        assert!(add_label(&index, 1, "a}").is_err());
    }
}
