//! TeX のログを、ファイルと行のついたメッセージに直す。

use crate::rules::Severity;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Topic {
    Error,
    /// 右にはみ出した幅（pt）は `Message::points`。
    Overfull,
    /// ページの下にはみ出した。長さは `Message::points`。
    Tall,
    UndefinedReference,
    UndefinedCitation,
    DuplicateLabel,
    MissingCharacter,
    Warning,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Message {
    pub severity: Severity,
    pub topic: Topic,
    pub text: String,
    /// ログに書かれたファイル名。
    pub file: Option<String>,
    /// 1 から数えた行の範囲。
    pub lines: Option<(usize, usize)>,
    pub points: f32,
    /// 表の行の中で起きた。
    pub in_alignment: bool,
    /// 元のログの行（0 から）。
    pub log_line: usize,
    /// 前のエラーから続いて出たもの。
    pub follows: Option<usize>,
}

pub fn parse(log: &str) -> Vec<Message> {
    let lines: Vec<&str> = log.lines().collect();
    let mut found: Vec<Message> = Vec::new();
    let mut files: Vec<Option<String>> = Vec::new();
    let mut at = 0;
    while at < lines.len() {
        let line = lines[at];
        let current = || files.iter().rev().find_map(Clone::clone);
        let mut message = Message {
            severity: Severity::Warning,
            topic: Topic::Warning,
            text: String::new(),
            file: current(),
            lines: None,
            points: 0.,
            in_alignment: false,
            log_line: at,
            follows: None,
        };
        if let Some((file, number, text)) = file_line_error(line) {
            message.severity = Severity::Error;
            message.topic = Topic::Error;
            message.file = Some(file.to_owned());
            message.lines = Some((number, number));
            message.text = with_context(text, &lines[at + 1..]);
        } else if let Some(text) = line.strip_prefix("! ") {
            message.severity = Severity::Error;
            message.topic = Topic::Error;
            message.text = with_context(text, &lines[at + 1..]);
            message.lines = lines[at + 1..].iter().take(12).find_map(|line| {
                let number = line.strip_prefix("l.")?;
                let number = number.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()?;
                Some((number, number))
            });
        } else if line.starts_with("Overfull \\hbox") {
            message.topic = Topic::Overfull;
            message.text = line.to_owned();
            message.points = between(line, "(", "pt").and_then(|n| n.parse().ok()).unwrap_or(0.);
            message.in_alignment = line.contains("in alignment");
            message.lines = line.rsplit_once("at lines ").and_then(|(_, range)| {
                let (from, to) = range.split_once("--")?;
                let digits = |text: &str| -> Option<usize> {
                    text.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()
                };
                Some((digits(from)?, digits(to)?))
            });
        } else if line.starts_with("Overfull \\vbox") {
            message.topic = Topic::Tall;
            message.text = line.to_owned();
            message.points = between(line, "(", "pt").and_then(|n| n.parse().ok()).unwrap_or(0.);
            message.lines = line.rsplit_once("at line ").and_then(|(_, number)| {
                let number = number.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()?;
                Some((number, number))
            });
        } else if line.starts_with("Missing character:") {
            message.topic = Topic::MissingCharacter;
            message.text = line.to_owned();
        } else if let Some(at_warning) = line.find(" Warning: ").filter(|end| {
            // 「Package x Warning:」「LaTeX Font Warning:」など、行の頭にあるものだけ。
            *end < 60 && !line.starts_with(['(', ')', ' '])
        }) {
            let mut text = line[at_warning + 10..].to_owned();
            // 続きの行は「(名前)」か空白で始まる。
            let mut next = at + 1;
            while let Some(more) = lines.get(next) {
                let Some(rest) = continuation(more) else { break };
                text.push(' ');
                text.push_str(rest.trim());
                next += 1;
            }
            if let Some((_, number)) = text.rsplit_once("on input line ") {
                let number = number.split(|c: char| !c.is_ascii_digit()).next();
                message.lines = number.and_then(|n| n.parse().ok()).map(|number| (number, number));
            }
            message.topic = if text.starts_with("Reference `") {
                Topic::UndefinedReference
            } else if text.starts_with("Citation `") {
                Topic::UndefinedCitation
            } else if text.starts_with("Label `") && text.contains("multiply") {
                Topic::DuplicateLabel
            } else {
                Topic::Warning
            };
            message.text = text;
            at = next - 1;
        } else {
            track_files(line, &mut files);
            at += 1;
            continue;
        }
        if message.topic == Topic::Error {
            message.follows = found.iter().rposition(|earlier| {
                earlier.topic == Topic::Error
                    && earlier.follows.is_none()
                    && earlier.file == message.file
                    && earlier.lines.is_some()
                    && earlier.lines == message.lines
            });
        }
        found.push(message);
        at += 1;
    }
    found
}

fn continuation(line: &str) -> Option<&str> {
    if let Some(rest) = line.strip_prefix('(') {
        let (name, rest) = rest.split_once(')')?;
        return (rest.starts_with("  ")
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
        .then_some(rest);
    }
    line.starts_with("               ").then_some(line)
}

/// `./a.tex:12: メッセージ`
fn file_line_error(line: &str) -> Option<(&str, usize, &str)> {
    let mut from = 0;
    while let Some(at) = line[from..].find(':').map(|at| from + at) {
        let rest = &line[at + 1..];
        if let Some((number, text)) = rest.split_once(": ")
            && let Ok(number) = number.parse()
            && line[..at].contains('.')
            && !line[..at].contains(['(', ')'])
        {
            return Some((&line[..at], number, text));
        }
        from = at + 1;
    }
    None
}

/// 「Undefined control sequence.」の後ろの、問題のコマンドまで含める。
fn with_context(text: &str, rest: &[&str]) -> String {
    if text.starts_with("Undefined control sequence")
        && let Some(line) = rest.iter().take(6).find(|line| line.starts_with("l."))
        && let Some(at) = line.rfind('\\')
    {
        return format!("{} {}", text.trim_end_matches('.'), line[at..].trim());
    }
    text.to_owned()
}

fn between<'a>(text: &'a str, from: &str, to: &str) -> Option<&'a str> {
    let rest = &text[text.find(from)? + from.len()..];
    Some(&rest[..rest.find(to)?])
}

/// 丸括弧で示される、いま読んでいるファイル。
fn track_files(line: &str, files: &mut Vec<Option<String>>) {
    let mut rest = line;
    while let Some(at) = rest.find(['(', ')']) {
        let open = rest.as_bytes()[at] == b'(';
        rest = &rest[at + 1..];
        if !open {
            files.pop();
            continue;
        }
        let end = rest.find(['(', ')', '"', '[', '{', '<']).unwrap_or(rest.len());
        let name = rest[..end].trim_end();
        // 空白を含む名前もあるので、拡張子のところまでを名前とみなす。
        let name = [".tex", ".sty", ".cls", ".aux", ".def", ".cfg", ".bbl", ".toc", ".ltx", ".fd"]
            .iter()
            .filter_map(|extension| name.find(extension).map(|at| &name[..at + extension.len()]))
            .min_by_key(|name| name.len());
        files.push(name.map(str::to_owned));
    }
}

/// ページが1つもないため、PDF ができなかった。
pub fn is_empty(log: &str) -> bool {
    log.to_ascii_lowercase().contains("no pages of output")
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOG: &str = r"This is LuaHBTeX, Version 1.24.0 (TeX Live 2026)
(./main.tex
LaTeX2e <2025-11-01>
(c:/texlive/2026/texmf-dist/tex/latex/base/article.cls
Document Class: article 2025/01/22
) (./report.tex
./report.tex:7: Undefined control sequence.
l.7 本文 \foo
              の続き
./report.tex:7: Missing $ inserted.

LaTeX Warning: Reference `fig:x' on page 1 undefined on input line 12.


Overfull \hbox (28.45pt too wide) in alignment at lines 20--24
 [] [] 

Overfull \hbox (3.0pt too wide) in paragraph at lines 30--31
[]\TU/lmr/m/n/10 abc

Package caption Warning: Unknown document class (or package),
(caption)                standard defaults will be used on input line 9.
)
LaTeX Warning: There were undefined references.
)
";

    #[test]
    fn reads_errors_warnings_and_positions() {
        let found = parse(LOG);
        assert_eq!(found.len(), 7, "{found:#?}");
        assert_eq!(found[0].text, "Undefined control sequence \\foo");
        assert_eq!(found[0].file.as_deref(), Some("./report.tex"));
        assert_eq!(found[0].lines, Some((7, 7)));
        assert_eq!(found[1].follows, Some(0));
        assert_eq!(found[2].topic, Topic::UndefinedReference);
        assert_eq!(found[2].file.as_deref(), Some("./report.tex"));
        assert!(found[3].in_alignment);
        assert_eq!(found[3].points, 28.45);
        assert_eq!(found[3].lines, Some((20, 24)));
        assert!(!found[4].in_alignment);
        assert!(found[5].text.ends_with("on input line 9."));
        assert_eq!(found[5].lines, Some((9, 9)));
        assert_eq!(found[6].file.as_deref(), Some("./main.tex"));
        assert_eq!(found[6].lines, None);
    }
}
