//! 参考文献。`thebibliography` の一覧を読み、足し、直す。ほかの文献の文字は変えない。

use std::collections::BTreeMap;
use std::ops::Range;

use crate::document::{Document, Edit};
use crate::index::{Index, Named, Span};
use crate::outline::check_text;
use crate::project::Project;
use crate::rules::Punctuation;

const LIST: &str = "thebibliography";

/// 一覧の中の1件。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub key: String,
    pub key_span: Span,
    /// `\bibitem` から本文の終わりまで。
    pub span: Span,
    pub body: Span,
}

/// `.bib` の1件。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub key: String,
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Book,
    Article,
    Web,
    Other,
}

impl Kind {
    pub const ALL: [(Self, &'static str); 4] = [
        (Self::Book, "本"),
        (Self::Article, "論文"),
        (Self::Web, "Webページ"),
        (Self::Other, "その他"),
    ];

    /// 入れてもらう項目。空なら、この名前を【】で囲んで残す。
    pub fn fields(self) -> &'static [&'static str] {
        match self {
            Self::Book => &["著者名", "書名", "出版社", "発行年"],
            Self::Article => &["著者名", "論文名", "雑誌名", "巻号", "ページ", "発行年"],
            Self::Web => &["組織名", "ページ名", "URL", "閲覧日"],
            Self::Other => &["内容"],
        }
    }
}

/// 区切りと囲みの形。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Style {
    comma: &'static str,
    stop: &'static str,
    book: (&'static str, &'static str),
    title: (&'static str, &'static str),
    paren: (&'static str, &'static str),
}

/// 文書にある文献から、書き方の形を読む。なければ本文の句読点に合わせる。
pub fn style<'a>(bodies: impl Iterator<Item = &'a str>, text: Option<Punctuation>) -> Style {
    let all: Vec<&str> = bodies.map(str::trim).collect();
    let count = |mark: &str| all.iter().map(|body| body.matches(mark).count()).sum::<usize>();
    let has = |mark: &str| count(mark) > 0;
    let most = |marks: &[&'static str], other: &'static str| {
        let best = marks.iter().rev().max_by_key(|mark| count(mark));
        best.copied().filter(|mark| has(mark)).unwrap_or(other)
    };
    let (comma, stop) =
        if text == Some(Punctuation::Kuten) { ("、", "。") } else { ("，", "．") };
    let ends = |mark: &str| all.iter().filter(|body| body.ends_with(mark)).count();
    let stops = ["．", "。", "."];
    let last = stops.into_iter().rev().max_by_key(|mark| ends(mark));
    // 1件もなければ標準の形、終わりに何も付けない文書では付けない。
    let stop = match last.filter(|mark| ends(mark) > 0) {
        Some(mark) => mark,
        None if all.is_empty() => stop,
        None => "",
    };
    let quoted = has("``") && !has("「");
    Style {
        comma: most(&["，", "、", ", "], comma),
        stop,
        book: if has("『") {
            ("『", "』")
        } else if has("\\textit{") {
            ("\\textit{", "}")
        } else if has("\\emph{") {
            ("\\emph{", "}")
        } else if has("「") {
            ("「", "」")
        } else {
            ("『", "』")
        },
        title: if quoted { ("``", "''") } else { ("「", "」") },
        paren: if !has("（") && has("(") { (" (", ")") } else { ("（", "）") },
    }
}

/// 文書にある文献と同じ書き方。
pub fn style_in(project: &Project, text: Option<Punctuation>) -> Style {
    let mut bodies = Vec::new();
    for path in project.reachable() {
        let (Some(document), Some(index)) = (project.document(&path), project.index(&path)) else {
            continue;
        };
        let text = document.text();
        bodies.extend(items(text, &index).into_iter().map(|item| text[item.body].to_owned()));
    }
    style(bodies.iter().map(String::as_str), text)
}

/// 一覧のあるファイル（なければルート文書）に1件を足す。ファイルと編集と、使った名前を返す。
pub fn add_to(
    project: &Project,
    kind: Kind,
    key: &str,
    body: &str,
) -> Result<(String, Edit, String), &'static str> {
    let paths = project.reachable();
    let mut known = Vec::new();
    let mut list = None;
    for path in &paths {
        let (Some(document), Some(index)) = (project.document(path), project.index(path)) else {
            continue;
        };
        known.extend(items(document.text(), &index).into_iter().map(|item| item.key));
        if list.is_none() && has_list(&index) {
            list = Some(path.as_str());
        }
    }
    let key = if key.is_empty() { free_key(kind, &known) } else { key.to_owned() };
    if known.contains(&key) {
        return Err("同じ名前の文献があります");
    }
    let file = list.or(project.root()).ok_or("最初に読むファイルを選んでください")?;
    let (document, index) =
        project.document(file).zip(project.index(file)).ok_or("参考文献を読めません")?;
    let edit = add(document, &index, &key, body)?;
    Ok((file.to_owned(), edit, key))
}

impl Style {
    /// 1件の本文。空の項目は、空とわかる形で残す。
    pub fn compose(&self, kind: Kind, values: &[String], url: &str) -> String {
        let at = |number: usize| {
            let value = values.get(number).map_or("", |value| value.trim());
            match value {
                "" => format!("【{}】", kind.fields()[number]),
                value => value.to_owned(),
            }
        };
        let around = |(open, close): (&str, &str), text: String| format!("{open}{text}{close}");
        let c = self.comma;
        let body = match kind {
            Kind::Book => [at(0), around(self.book, at(1)), at(2), at(3)].join(c),
            Kind::Article => [at(0), around(self.title, at(1)), at(2), at(3), at(4), at(5)].join(c),
            Kind::Web => {
                let address = match values.get(2).map_or("", |url| url.trim()) {
                    "" => at(2),
                    address => format!("\\{url}{{{address}}}"),
                };
                let seen = around(self.paren, format!("閲覧日：{}", at(3)));
                format!("{}{seen}", [at(0), around(self.title, at(1)), address].join(c))
            }
            Kind::Other => at(0),
        };
        let done = body.ends_with(['．', '。', '.']) && !self.stop.is_empty();
        if done { body } else { format!("{body}{}", self.stop) }
    }
}

fn list(index: &Index) -> Option<&crate::index::Environment> {
    index.environments.iter().find(|environment| environment.name == LIST)
}

pub fn has_list(index: &Index) -> bool {
    list(index).is_some()
}

pub fn items(text: &str, index: &Index) -> Vec<Item> {
    let Some(list) = list(index) else { return Vec::new() };
    let found: Vec<&Named> =
        index.bib_items.iter().filter(|item| list.body.contains(&item.span.start)).collect();
    found
        .iter()
        .enumerate()
        .map(|(number, item)| {
            let end = found.get(number + 1).map_or(list.body.end, |next| next.span.start);
            let written = &text[item.span.end..end];
            let start = item.span.end + (written.len() - written.trim_start().len());
            let end = (item.span.end + written.trim_end().len()).max(start.min(end));
            Item {
                key: item.name.clone(),
                key_span: item.name_span.clone(),
                span: item.span.start..end.max(item.span.end),
                body: start.min(end)..end,
            }
        })
        .collect()
}

pub fn check_key(key: &str) -> Result<(), &'static str> {
    if key.is_empty() {
        return Err("文献の名前を入れてください");
    }
    let bad = |c: char| c.is_whitespace() || ",{}%#\\~$&^[]".contains(c);
    if key.contains(bad) {
        Err("文献の名前に使えない文字があります")
    } else {
        Ok(())
    }
}

/// まだ使っていない名前。
pub fn free_key(kind: Kind, known: &[String]) -> String {
    let stem = match kind {
        Kind::Book => "book",
        Kind::Article => "article",
        Kind::Web => "web",
        Kind::Other => "ref",
    };
    (1..).map(|n| format!("{stem}{n}")).find(|key| !known.contains(key)).unwrap_or_default()
}

/// 一覧の末尾に足す。一覧がなければ `\end{document}` の前に作る。
pub fn add(
    document: &Document,
    index: &Index,
    key: &str,
    body: &str,
) -> Result<Edit, &'static str> {
    check_key(key)?;
    let (text, newline) = (document.text(), document.newline());
    let Some(list) = list(index) else {
        let end = index
            .environments
            .iter()
            .find(|environment| environment.name == "document")
            .ok_or("参考文献を加える場所がありません")?;
        let at = document.line_range(document.line_of(end.body.end)).start.max(end.body.start);
        let lead = if text[..at].ends_with('\n') { "" } else { newline };
        return Ok(Edit::insert(
            at,
            format!(
                "{lead}\\begin{{{LIST}}}{{99}}{newline}  \\bibitem{{{key}}} {body}{newline}\
                 \\end{{{LIST}}}{newline}"
            ),
        ));
    };
    let known = items(text, index);
    let indent = known.last().map_or("  ", |item| {
        let line = text[..item.span.start].rfind('\n').map_or(0, |at| at + 1);
        let lead = &text[line..item.span.start];
        if lead.trim().is_empty() { lead } else { "  " }
    });
    let end = list.body.start + text[list.body.clone()].trim_end().len();
    Ok(Edit::insert(end, format!("{newline}{indent}\\bibitem{{{key}}} {body}")))
}

/// 1件を消す。前後の行は残す。
pub fn remove(text: &str, item: &Item) -> Edit {
    let line = text[..item.span.start].rfind('\n').map_or(0, |at| at + 1);
    let alone = text[line..item.span.start].trim().is_empty();
    let rest = &text[item.span.end..];
    let next = rest.find('\n').filter(|at| rest[..*at].trim().is_empty());
    match next {
        Some(at) if alone => Edit::new(line..item.span.end + at + 1, ""),
        _ => Edit::new(item.span.clone(), ""),
    }
}

/// 本文を直す欄に出す文字。改行は、組んだときと同じ空白にする。
pub fn one_line(text: &str) -> Result<String, &'static str> {
    if text.replace("\\%", "").contains('%') || text.contains("\n\n") || text.contains("\r\n\r\n") {
        return Err("コメントか空行を含むため、ソースで直してください");
    }
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
    Ok(lines.join(" "))
}

/// 本文を直す。変わらなければ `None`。
pub fn rewrite(text: &str, item: &Item, body: &str) -> Result<Option<Edit>, &'static str> {
    if one_line(&text[item.body.clone()])? == body.trim() {
        return Ok(None);
    }
    check_text(body)?;
    if body.trim().is_empty() {
        return Err("本文を入れてください");
    }
    let lead = if text[item.key_span.end..item.body.start].ends_with('}') { " " } else { "" };
    Ok(Some(Edit::new(item.body.clone(), format!("{lead}{}", body.trim()))))
}

/// 組んだ後の1行に近い、読むための文字。
pub fn plain(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        rest = &rest[c.len_utf8()..];
        match c {
            '\\' => {
                let length = rest.bytes().take_while(u8::is_ascii_alphabetic).count();
                if length == 0 {
                    // `\%` などは、その文字を出す。
                    if let Some(next) = rest.chars().next() {
                        if !next.is_whitespace() && next != '\\' {
                            result.push(next);
                        }
                        rest = &rest[next.len_utf8()..];
                    }
                } else {
                    rest = rest[length..].trim_start_matches(' ');
                }
            }
            '{' | '}' => {}
            '~' => result.push(' '),
            '\r' | '\n' => {
                if !result.ends_with(' ') {
                    result.push(' ');
                }
                rest = rest.trim_start();
            }
            '`' if rest.starts_with('`') => {
                result.push('“');
                rest = &rest[1..];
            }
            '\'' if rest.starts_with('\'') => {
                result.push('”');
                rest = &rest[1..];
            }
            c => result.push(c),
        }
    }
    result.trim().to_owned()
}

/// `.bib` を読む。引用を選ぶためのもので、書き換えはしない。
pub fn records(text: &str) -> Vec<Record> {
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find('@') {
        rest = &rest[at + 1..];
        let Some(open) = rest.find(['{', '(']) else { break };
        let kind = rest[..open].trim().to_ascii_lowercase();
        if kind.is_empty() || !kind.bytes().all(|b| b.is_ascii_alphabetic()) {
            continue;
        }
        rest = &rest[open + 1..];
        let Some(end) = closing(rest) else { break };
        let entry = &rest[..end];
        rest = &rest[end..];
        if matches!(kind.as_str(), "comment" | "string" | "preamble") {
            continue;
        }
        let Some((key, fields)) = entry.split_once(',') else { continue };
        let fields = fields_of(fields);
        let get = |name: &str| fields.get(name).map(|value| plain(value));
        let parts = [
            get("author").or_else(|| get("editor")).or_else(|| get("organization")),
            get("title"),
            get("year").or_else(|| get("date")),
        ];
        let text: Vec<String> = parts.into_iter().flatten().filter(|t| !t.is_empty()).collect();
        found.push(Record { key: key.trim().to_owned(), text: text.join("，") });
    }
    found
}

/// 開いた括弧に対応する、閉じ括弧の位置。
fn closing(text: &str) -> Option<usize> {
    let mut depth = 0_usize;
    let mut escaped = false;
    for (at, c) in text.char_indices() {
        match c {
            _ if escaped => {
                escaped = false;
                continue;
            }
            '\\' => escaped = true,
            '{' => depth += 1,
            '}' | ')' if depth == 0 => return Some(at),
            '}' => depth -= 1,
            _ => {}
        }
    }
    None
}

fn fields_of(text: &str) -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    let mut rest = text;
    while let Some((name, value)) = rest.split_once('=') {
        let value = value.trim_start();
        let end = match value.chars().next() {
            Some('{') => closing(&value[1..]).map(|end| (1..end + 1, end + 2)),
            Some('"') => {
                let mut depth = 0;
                let end = value[1..].char_indices().find(|(_, c)| {
                    match c {
                        '{' => depth += 1,
                        '}' => depth -= 1,
                        _ => {}
                    }
                    *c == '"' && depth == 0
                });
                end.map(|(end, _)| (1..end + 1, end + 2))
            }
            _ => {
                let end = value.find(',').unwrap_or(value.len());
                Some((0..end, end))
            }
        };
        let Some((range, after)): Option<(Range<usize>, usize)> = end else { break };
        let name = name.trim().trim_start_matches(',').trim().to_ascii_lowercase();
        found.insert(name, value[range].trim().to_owned());
        rest = value.get(after..).unwrap_or("");
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::Syntax;

    /// 実験III のテンプレートと同じ形。
    const TEXT: &str = "\\begin{document}\r\n本文\\cite{bib:web}．\r\n\
        \\begin{thebibliography}{9}\r\n  \\bibitem{bib:example} 著者名，『書名』，出版社，発行年．\r\n  \
        \\bibitem{bib:web} 組織名，「ページ名」，\\url{https://a.b/x_y}\r\n    （閲覧日：年月日）．\r\n\
        \\end{thebibliography}\r\n\r\n\\end{document}\r\n";

    fn index(text: &str) -> (Document, Index) {
        let document = Document::from_text(text);
        let index = Index::build(&document, &Syntax::default());
        (document, index)
    }

    fn applied(text: &str, edit: Edit) -> String {
        let mut document = Document::from_text(text);
        document.apply(vec![edit], "x").unwrap();
        document.text().to_owned()
    }

    fn values(all: &[&str]) -> Vec<String> {
        all.iter().map(|value| (*value).to_owned()).collect()
    }

    #[test]
    fn new_items_follow_the_shape_of_the_list() {
        let (document, index) = index(TEXT);
        let known = items(TEXT, &index);
        let style = style(known.iter().map(|item| &TEXT[item.body.clone()]), None);
        let book = style.compose(Kind::Book, &values(&["山田", "回路", "", "2020"]), "url");
        assert_eq!(book, "山田，『回路』，【出版社】，2020．");
        let web = style.compose(Kind::Web, &values(&["", "手引き", "https://a.b/%20", ""]), "url");
        assert_eq!(web, "【組織名】，「手引き」，\\url{https://a.b/%20}（閲覧日：【閲覧日】）．");
        assert_eq!(style.compose(Kind::Other, &values(&["私信．"]), "url"), "私信．");

        let after = applied(TEXT, add(&document, &index, "new", &book).unwrap());
        assert!(after.contains(&format!("）．\r\n  \\bibitem{{new}} {book}\r\n\\end{{the")));
        assert_eq!(after.replace(&format!("\r\n  \\bibitem{{new}} {book}"), ""), TEXT);
        assert!(add(&document, &index, "a b", "x").is_err());
    }

    #[test]
    fn the_style_is_read_from_the_document() {
        let read = |bodies: &[&str], text| {
            style(bodies.iter().copied(), text).compose(
                Kind::Article,
                &values(&["A", "T", "J", "1", "2", "2020"]),
                "url",
            )
        };
        assert_eq!(read(&[], Some(Punctuation::Kuten)), "A、「T」、J、1、2、2020。");
        assert_eq!(read(&["A. B, ``C'', D, 2001."], None), "A, ``T'', J, 1, 2, 2020.");
        assert_eq!(read(&["著者，「題」，2001"], None), "A，「T」，J，1，2，2020");
    }

    #[test]
    fn a_list_is_made_when_missing() {
        let text = "\\begin{document}\nx\n\\end{document}\n";
        let (document, index) = index(text);
        let after = applied(text, add(&document, &index, "a", "b").unwrap());
        assert_eq!(
            after,
            "\\begin{document}\nx\n\\begin{thebibliography}{99}\n  \\bibitem{a} b\n\
             \\end{thebibliography}\n\\end{document}\n"
        );
        assert_eq!(items(&after, &self::index(&after).1).len(), 1);
    }

    #[test]
    fn one_item_changes_and_the_rest_stays() {
        let (_, index) = index(TEXT);
        let known = items(TEXT, &index);
        assert_eq!(known[0].key, "bib:example");
        assert_eq!(&TEXT[known[0].body.clone()], "著者名，『書名』，出版社，発行年．");
        let body = one_line(&TEXT[known[1].body.clone()]).unwrap();
        assert_eq!(body, "組織名，「ページ名」，\\url{https://a.b/x_y} （閲覧日：年月日）．");
        assert_eq!(rewrite(TEXT, &known[1], &body), Ok(None));
        let edit = rewrite(TEXT, &known[0], "別の本．").unwrap().unwrap();
        assert_eq!(
            applied(TEXT, edit),
            TEXT.replace("著者名，『書名』，出版社，発行年．", "別の本．")
        );
        assert!(rewrite(TEXT, &known[0], "閉じない{").is_err());

        let first = applied(TEXT, remove(TEXT, &known[0]));
        assert_eq!(
            first,
            TEXT.replace("  \\bibitem{bib:example} 著者名，『書名』，出版社，発行年．\r\n", "")
        );
        let last = applied(TEXT, remove(TEXT, &known[1]));
        assert!(last.contains("発行年．\r\n\\end{thebibliography}"), "{last}");
    }

    #[test]
    fn empty_items_are_safe() {
        let text = "\\begin{thebibliography}{9}\\bibitem{a}\\bibitem{b}\n\\end{thebibliography}";
        let (_, index) = index(text);
        let known = items(text, &index);
        assert_eq!(known.len(), 2);
        assert_eq!(&text[known[0].body.clone()], "");
        let edit = rewrite(text, &known[0], "x").unwrap().unwrap();
        assert!(applied(text, edit).contains("\\bibitem{a} x\\bibitem{b}"));
    }

    #[test]
    fn reads_what_a_person_would_see() {
        assert_eq!(
            plain("A~B，\\textit{C}，\\url{https://a.b/x\\_y}\r\n  50\\%"),
            "A B，C，https://a.b/x_y 50%"
        );
        let bib = "@comment{x}\n@Book{knuth, author = {Donald {E.} Knuth}, title=\"The {\\TeX}book\",\n year = 1984}\n\
            @article{b,title={あ, い},month=jan}\n@misc{broken, title={";
        let found = records(bib);
        assert_eq!(found.len(), 2, "{found:?}");
        assert_eq!(
            (found[0].key.as_str(), found[0].text.as_str()),
            ("knuth", "Donald E. Knuth，The book，1984")
        );
        assert_eq!(found[1].text, "あ, い");
    }
}
