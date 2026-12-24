//! URL の挿入。URL そのものは変えず、TeX での書き方だけを整える。

use std::ops::Range;

use crate::document::Edit;
use crate::index::Index;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// URL をそのまま見せる。
    Show,
    /// 表示する文字にリンクを付ける。
    Link,
    /// 参考文献に加える。
    Reference,
    /// 普通の文字として貼る。
    Plain,
}

/// 文字列が1つの URL だけなら、それを返す。
pub fn only_url(text: &str) -> Option<&str> {
    let text = text.trim();
    let rest = text.strip_prefix("https://").or_else(|| text.strip_prefix("http://"))?;
    let good = !rest.is_empty()
        && !text
            .contains(|c: char| c.is_whitespace() || c.is_control() || "<>\"{}\\^`|".contains(c));
    good.then_some(text)
}

/// URL の終わりの候補。先頭が貼り付けたとおりのもの。2つ以上あれば、選んでもらう。
pub fn endings(url: &str) -> Vec<&str> {
    let mut found = vec![url];
    let mut rest = url;
    while let Some(last) = rest.chars().next_back() {
        let unbalanced = |open: char| rest.matches(open).count() < rest.matches(last).count();
        let doubtful = match last {
            '.' | ',' | ';' | ':' | '!' | '?' | '、' | '。' | '，' | '．' | '」' | '）' | '\'' => {
                true
            }
            ')' => unbalanced('('),
            ']' => unbalanced('['),
            _ => false,
        };
        if !doubtful {
            break;
        }
        rest = &rest[..rest.len() - last.len_utf8()];
        found.push(rest);
    }
    found
}

/// `\url` や `\href` の中か。二重に包まないため。
pub fn is_inside(index: &Index, at: usize) -> bool {
    index.urls.iter().any(|call| call.span.start < at && at < call.span.end)
}

/// 文章の中で特別な意味を持つ字を、そのまま出す書き方にする。
pub fn escape(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '%' | '#' | '&' | '_' | '$' | '{' | '}' => {
                result.push('\\');
                result.push(c);
            }
            '~' => result.push_str("\\textasciitilde{}"),
            '^' => result.push_str("\\textasciicircum{}"),
            '\\' => result.push_str("\\textbackslash{}"),
            c => result.push(c),
        }
    }
    result
}

/// `\href` の1つ目の引数。ほかのコマンドの引数の中に置かれても壊れない書き方にする。
fn in_href(url: &str) -> String {
    url.replace('%', "\\%").replace('#', "\\#").replace('&', "\\&")
}

/// 挿入する文字。`Reference` は、文献の一覧に加える。
pub fn text_for(mode: Mode, url: &str, label: &str, command: &str) -> String {
    match mode {
        Mode::Show | Mode::Reference => format!("\\{command}{{{url}}}"),
        Mode::Link => {
            let label = if label.trim().is_empty() { escape(url) } else { label.trim().to_owned() };
            format!("\\href{{{}}}{{{label}}}", in_href(url))
        }
        Mode::Plain => escape(url),
    }
}

/// 必要なパッケージがなければ、読み込みを足す編集。
pub fn package_edit(text: &str, index: &Index, name: &str, newline: &str) -> Option<Edit> {
    package_with(text, index, name, "", newline)
}

pub fn package_with(
    text: &str,
    index: &Index,
    name: &str,
    option: &str,
    newline: &str,
) -> Option<Edit> {
    if index.has_package(name) {
        return None;
    }
    let class = index.class.as_ref()?;
    // 最後の \usepackage の行の後ろ。なければ文書クラスの後ろ。
    let after: Range<usize> =
        index.packages.last().map_or(class.span.clone(), |package| package.span.clone());
    let line = text[after.end..].find('\n').map_or(text.len(), |at| after.end + at);
    let line = text[..line].trim_end_matches('\r').len();
    let option = if option.is_empty() { String::new() } else { format!("[{option}]") };
    Some(Edit::insert(line, format!("{newline}\\usepackage{option}{{{name}}}")))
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
    fn recognises_a_single_url() {
        assert_eq!(only_url(" https://a.b/c?x=%20#y\n"), Some("https://a.b/c?x=%20#y"));
        for text in
            ["https://", "a https://a.b", "https://a.b c", "ftp://a", "https://a.b/}\\input{x}"]
        {
            assert_eq!(only_url(text), None, "{text}");
        }
    }

    #[test]
    fn doubtful_endings_are_offered() {
        assert_eq!(endings("https://a.b/c"), ["https://a.b/c"]);
        assert_eq!(
            endings("https://a.b/c)."),
            ["https://a.b/c).", "https://a.b/c)", "https://a.b/c"]
        );
        assert_eq!(endings("https://a.b/c_(d)"), ["https://a.b/c_(d)"]);
    }

    #[test]
    fn keeps_every_character_of_the_url() {
        let url = "https://a.b/~x/%E3%81%82?p=1&q=_#s";
        assert_eq!(text_for(Mode::Show, url, "", "url"), format!("\\url{{{url}}}"));
        let link = text_for(Mode::Link, url, "説明", "url");
        assert_eq!(link, "\\href{https://a.b/~x/\\%E3\\%81\\%82?p=1\\&q=_\\#s}{説明}");
        let inserted = index(&text_for(Mode::Show, url, "", "url"));
        assert_eq!(inserted.urls.len(), 1);
        assert!(is_inside(&inserted, 10));
    }

    #[test]
    fn package_is_added_after_the_last_one() {
        let text = "\\documentclass{a}\r\n\\usepackage{b} % x\r\n\\begin{document}\r\n";
        let edit = package_edit(text, &index(text), "url", "\r\n").unwrap();
        let mut document = Document::from_text(text);
        document.apply(vec![edit], "x").unwrap();
        assert!(document.text().contains("{b} % x\r\n\\usepackage{url}\r\n\\begin"));
        assert_eq!(package_edit(text, &index(text), "b", "\n"), None);
    }
}
