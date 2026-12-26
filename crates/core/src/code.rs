//! ソースコードの掲載。外部ファイルから読む方法と、本文へ写す方法を区別する。

use std::ops::RangeInclusive;

use crate::document::Edit;
use crate::index::{Call, Index, Span};
use crate::rules::CodeBackend;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Language {
    C,
    Cpp,
    Java,
    Python,
    Sql,
    JavaScript,
    Rust,
    Shell,
    Text,
}

impl Language {
    pub const ALL: [Self; 9] = [
        Self::C,
        Self::Cpp,
        Self::Java,
        Self::Python,
        Self::Sql,
        Self::JavaScript,
        Self::Rust,
        Self::Shell,
        Self::Text,
    ];

    pub fn of(path: &str) -> Self {
        let extension = path.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
        match extension.as_deref() {
            Some("c" | "h") => Self::C,
            Some("cpp" | "cc" | "hpp") => Self::Cpp,
            Some("java") => Self::Java,
            Some("py") => Self::Python,
            Some("sql") => Self::Sql,
            Some("js" | "ts") => Self::JavaScript,
            Some("rs") => Self::Rust,
            Some("sh") => Self::Shell,
            _ => Self::Text,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::C => "C",
            Self::Cpp => "C++",
            Self::Java => "Java",
            Self::Python => "Python",
            Self::Sql => "SQL",
            Self::JavaScript => "JavaScript",
            Self::Rust => "Rust",
            Self::Shell => "シェル",
            Self::Text => "色分けなし",
        }
    }

    /// 組み込みで対応していない言語は `None`。勝手に別の言語にしない。
    fn listings(self) -> Option<&'static str> {
        Some(match self {
            Self::C => "C",
            Self::Cpp => "C++",
            Self::Java => "Java",
            Self::Python => "Python",
            Self::Sql => "SQL",
            Self::Shell => "bash",
            Self::JavaScript | Self::Rust | Self::Text => return None,
        })
    }

    fn minted(self) -> &'static str {
        match self {
            Self::C => "c",
            Self::Cpp => "cpp",
            Self::Java => "java",
            Self::Python => "python",
            Self::Sql => "sql",
            Self::JavaScript => "javascript",
            Self::Rust => "rust",
            Self::Shell => "bash",
            Self::Text => "text",
        }
    }
}

/// PDF での見た目。エディタの色分けとは別のもの。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Look {
    /// 色を使わず、予約語を太字にする。
    #[default]
    Report,
    Color,
    /// 白黒の印刷で差が出るよう、注釈を斜体にする。
    Mono,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Style {
    pub look: Look,
    pub numbers: bool,
    pub frame: bool,
    pub background: bool,
    /// `small` など。
    pub size: String,
    pub tab: u8,
    pub wrap: bool,
    /// 行の高さの倍率。
    pub spacing: f32,
}

impl Default for Style {
    fn default() -> Self {
        Self {
            look: Look::Report,
            numbers: true,
            frame: true,
            background: false,
            size: "small".into(),
            tab: 4,
            wrap: true,
            spacing: 1.,
        }
    }
}

/// 掲載する範囲（1 から）。`None` は全体。
pub type Lines = Option<RangeInclusive<usize>>;

/// 外部ファイルから読み込む書き方。
pub fn external(
    backend: CodeBackend,
    path: &str,
    language: Language,
    lines: &Lines,
    style: &str,
) -> String {
    let mut options = Vec::new();
    if backend == CodeBackend::Listings {
        if let Some(name) = language.listings() {
            options.push(format!("language={name}"));
        }
        if !style.is_empty() {
            options.push(format!("style={style}"));
        }
    }
    if let Some(lines) = lines {
        options.push(format!("firstline={}", lines.start()));
        options.push(format!("lastline={}", lines.end()));
        // 途中から載せるときも、元のファイルの行番号にする。
        options.push(match backend {
            CodeBackend::Listings => format!("firstnumber={}", lines.start()),
            CodeBackend::Minted => "firstnumber=last".replace("last", &lines.start().to_string()),
        });
    }
    let options =
        if options.is_empty() { String::new() } else { format!("[{}]", options.join(",")) };
    match backend {
        CodeBackend::Listings => format!("\\lstinputlisting{options}{{{path}}}"),
        CodeBackend::Minted => format!("\\inputminted{options}{{{}}}{{{path}}}", language.minted()),
    }
}

const MARK: &str = "% コード：";

/// 元のファイルと行を示す注釈。
pub(crate) fn mark(path: &str, lines: &Lines) -> String {
    let range = lines.as_ref().map(|l| format!(" {}-{}", l.start(), l.end())).unwrap_or_default();
    format!("{MARK}{path}{range}")
}

/// 写したコードの前に注釈の行があれば、その始まり。なければ `at` のまま。
pub(crate) fn start_with_mark(text: &str, at: usize) -> usize {
    let line = text[..at].rfind('\n').map_or(0, |found| found + 1);
    let Some(end) = line.checked_sub(1).filter(|_| text[line..at].trim().is_empty()) else {
        return at;
    };
    let above = text[..end].rfind('\n').map_or(0, |found| found + 1);
    if text[above..end].trim_start().starts_with(MARK) { above } else { at }
}

/// 本文へ写す書き方。元のファイルを注釈に残し、後で写し直せるようにする。
pub fn copied(
    backend: CodeBackend,
    path: &str,
    language: Language,
    lines: &Lines,
    source: &str,
    newline: &str,
) -> Result<String, &'static str> {
    let body = select(source, lines).ok_or("指定した行がファイルにありません")?;
    let (begin, end) = match backend {
        CodeBackend::Listings => (
            match language.listings() {
                Some(name) => format!("\\begin{{lstlisting}}[language={name}]"),
                None => "\\begin{lstlisting}".to_owned(),
            },
            "\\end{lstlisting}",
        ),
        CodeBackend::Minted => {
            (format!("\\begin{{minted}}{{{}}}", language.minted()), "\\end{minted}")
        }
    };
    if body.contains(end) {
        return Err("コードの中に環境の終わりと同じ文字があるため、写せません");
    }
    let mark = mark(path, lines);
    Ok(format!("{mark}{newline}{begin}{newline}{}{newline}{end}", body.replace('\n', newline)))
}

fn select(source: &str, lines: &Lines) -> Option<String> {
    let all: Vec<&str> = source.lines().collect();
    let chosen = match lines {
        None => &all[..],
        Some(lines) => all.get(lines.start().checked_sub(1)?..*lines.end())?,
    };
    Some(chosen.join("\n"))
}

/// 写したコードと、元のファイル。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Copied {
    pub path: String,
    pub lines: Lines,
    /// コードだけの範囲。
    pub body: Span,
}

pub fn copies(text: &str, index: &Index) -> Vec<Copied> {
    index
        .environments
        .iter()
        .filter(|environment| crate::index::is_code(&environment.name))
        .filter_map(|environment| {
            let before = text[..environment.span.start].trim_end_matches([' ', '\t']);
            let before = before.strip_suffix('\n')?.trim_end_matches('\r');
            let line = &before[before.rfind('\n').map_or(0, |at| at + 1)..];
            let rest = line.trim_start().strip_prefix(MARK)?.trim();
            let (path, lines) = match rest.rsplit_once(' ').and_then(|(path, range)| {
                let (from, to) = range.split_once('-')?;
                Some((path, from.parse::<usize>().ok()?..=to.parse::<usize>().ok()?))
            }) {
                Some((path, lines)) => (path, Some(lines)),
                None => (rest, None),
            };
            let body = &text[environment.body.clone()];
            let lead = body.find('\n')? + 1;
            let tail = body.rfind('\n')?;
            let end = body[..tail].trim_end_matches('\r').len().max(lead);
            Some(Copied {
                path: path.to_owned(),
                lines,
                body: environment.body.start + lead..environment.body.start + end,
            })
        })
        .collect()
}

/// 元のファイルが変わっていれば、写し直す編集。同じなら `None`。
pub fn refresh(
    text: &str,
    copied: &Copied,
    source: &str,
    newline: &str,
) -> Result<Option<Edit>, &'static str> {
    let body = select(source, &copied.lines).ok_or("指定した行がファイルにありません")?;
    let body = body.replace('\n', newline);
    Ok((text[copied.body.clone()] != body).then(|| Edit::new(copied.body.clone(), body)))
}

/// 言語ごとの見た目の定義。ルート文書の本文の前に置く。
pub fn definition(language: Language, style: &Style, newline: &str) -> String {
    let (keyword, comment, string) = match style.look {
        Look::Report => ("\\bfseries", "\\normalfont\\ttfamily", "\\ttfamily"),
        Look::Mono => ("\\bfseries", "\\itshape", "\\ttfamily"),
        Look::Color => (
            "\\color[rgb]{0.05,0.25,0.60}\\bfseries",
            "\\color[rgb]{0.35,0.42,0.35}",
            "\\color[rgb]{0.60,0.15,0.10}",
        ),
    };
    let mut lines = vec![
        format!("basicstyle=\\ttfamily\\{}", style.size),
        format!("keywordstyle={keyword}"),
        format!("commentstyle={comment}"),
        format!("stringstyle={string}"),
        format!("tabsize={}", style.tab.clamp(1, 16)),
        format!("breaklines={}", style.wrap),
        format!("lineskip={:.1}pt", (style.spacing.clamp(0.8, 2.) - 1.) * 12.),
        format!("numbers={}", if style.numbers { "left" } else { "none" }),
        format!("frame={}", if style.frame { "single" } else { "none" }),
        "showstringspaces=false".into(),
        "columns=fullflexible".into(),
        "keepspaces=true".into(),
    ];
    if style.numbers {
        lines.push("numberstyle=\\tiny".into());
    }
    if style.background {
        lines.push("backgroundcolor=\\color[gray]{0.95}".into());
    }
    format!(
        "\\lstdefinestyle{{{}}}{{{newline}  {}{newline}}}",
        style_name(language),
        lines.join(&format!(",{newline}  "))
    )
}

pub fn style_name(language: Language) -> String {
    format!("code-{}", language.minted())
}

/// 文書がコードの見た目として決めているもの。`\lstset` を、書いた順に重ねる。
pub fn document_style<'a>(parts: impl Iterator<Item = (&'a str, &'a Index)>) -> Style {
    let mut style = Style { numbers: false, frame: false, wrap: false, ..Style::default() };
    for (text, index) in parts {
        for call in index.settings.iter().filter(|call| call.name == "lstset") {
            let Some(argument) = call.required(0) else { continue };
            for part in text[argument.span.clone()].split(',') {
                let Some((name, value)) = part.split_once('=') else { continue };
                let value = value.trim();
                let on = !matches!(value, "none" | "false" | "{}" | "");
                match name.trim() {
                    "numbers" => style.numbers = on,
                    "frame" => style.frame = on,
                    "breaklines" => style.wrap = on,
                    _ => {}
                }
            }
        }
    }
    style
}

/// 見た目の定義を足すか、書き換える編集。
pub fn set_style(
    text: &str,
    index: &Index,
    language: Language,
    style: &Style,
    newline: &str,
) -> Option<Edit> {
    let name = style_name(language);
    let known = index.settings.iter().find(|call: &&Call| {
        call.name == "lstdefinestyle"
            && call.required(0).is_some_and(|argument| text[argument.span.clone()] == name)
    });
    let new = definition(language, style, newline);
    if let Some(call) = known {
        return Some(Edit::new(call.span.clone(), new));
    }
    let document = index.environments.iter().find(|environment| environment.name == "document")?;
    Some(Edit::insert(document.span.start, format!("{new}{newline}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Document;
    use crate::index::Syntax;

    fn index(text: &str) -> Index {
        Index::build(&Document::from_text(text), &Syntax::default())
    }

    #[test]
    fn external_files_use_the_backend_of_the_template() {
        let lines = Some(3..=9);
        assert_eq!(
            external(CodeBackend::Listings, "code/a.py", Language::Python, &lines, ""),
            r"\lstinputlisting[language=Python,firstline=3,lastline=9,firstnumber=3]{code/a.py}"
        );
        assert_eq!(
            external(CodeBackend::Minted, "a.c", Language::of("a.c"), &None, ""),
            r"\inputminted{c}{a.c}"
        );
        assert_eq!(
            external(CodeBackend::Listings, "a.rs", Language::Rust, &None, ""),
            r"\lstinputlisting{a.rs}"
        );
    }

    #[test]
    fn copies_can_be_refreshed() {
        let source = "a\nb\nc\nd\n";
        let text =
            copied(CodeBackend::Listings, "x y.c", Language::C, &Some(2..=3), source, "\r\n")
                .unwrap();
        let text = format!("本文\r\n{text}\r\n後\r\n");
        let found = copies(&text, &index(&text));
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].path.as_str(), found[0].lines.clone()), ("x y.c", Some(2..=3)));
        assert_eq!(&text[found[0].body.clone()], "b\r\nc");
        assert_eq!(refresh(&text, &found[0], source, "\r\n"), Ok(None));
        let edit = refresh(&text, &found[0], "a\nB\nc\n", "\r\n").unwrap().unwrap();
        assert_eq!(edit.text, "B\r\nc");
        assert!(refresh(&text, &found[0], "a\n", "\r\n").is_err());
        assert!(
            copied(CodeBackend::Listings, "a", Language::C, &None, "\\end{lstlisting}", "\n")
                .is_err()
        );
    }

    #[test]
    fn styles_are_kept_per_language() {
        let text = "\\documentclass{a}\n\\begin{document}\n\\end{document}\n";
        let mut document = Document::from_text(text);
        let set = |document: &mut Document, language, style: &Style| {
            let index = index(document.text());
            let edit = set_style(document.text(), &index, language, style, "\n").unwrap();
            document.apply(vec![edit], "x").unwrap();
        };
        set(&mut document, Language::C, &Style::default());
        set(&mut document, Language::Python, &Style { look: Look::Color, ..Style::default() });
        set(&mut document, Language::C, &Style { numbers: false, ..Style::default() });
        let result = document.text();
        assert_eq!(result.matches("\\lstdefinestyle").count(), 2);
        assert_eq!(result.matches("numbers=none").count(), 1);
        assert!(result.contains("{code-python}") && result.contains("{code-c}"));
        assert!(index(result).problems.is_empty());
    }

    #[test]
    fn the_document_decides_the_look() {
        let text =
            "\\lstset{basicstyle=\\ttfamily,numbers=left,frame=single}\n\\lstset{frame=none}";
        let index = index(text);
        let style = document_style([(text, &index)].into_iter());
        assert!(style.numbers && !style.frame && !style.wrap);
    }
}
