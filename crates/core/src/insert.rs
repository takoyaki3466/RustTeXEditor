//! 新しく入れるものの場所。カーソルの位置に入れ、入れられない所では理由を返す。

use crate::document::{Document, Edit};
use crate::index::{Index, is_code, is_tabular};
use crate::lexer::Kind;

/// 入れるものの形。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    /// 図・表・コードなど、自分の行を持つもの。
    Block,
    /// 文の中に入るもの。
    Inline,
    /// 参照と文献の番号。数式の中にも入る。
    Reference,
    /// 数式の中だけに入るもの。
    InMath,
}

/// カーソルの位置に入れてよいか。
pub fn check(
    document: &Document,
    index: &Index,
    at: usize,
    shape: Shape,
) -> Result<(), &'static str> {
    let text = document.text();
    if at > text.len() || !text.is_char_boundary(at) {
        return Err("カーソルの位置に入れられません");
    }
    let body = index.body(text.len());
    if body.is_empty() && index.class.is_some() || at < body.start || body.end < at {
        return Err("本文の中にカーソルを置いてください");
    }
    let next = index.tokens.partition_point(|token| token.end <= at);
    // カーソルのすぐ前と、カーソルの下の字句。
    let before = next.checked_sub(1).map(|number| index.tokens[number]);
    let under = index.tokens.get(next).copied().filter(|token| token.start < at);
    let comment =
        |token: &crate::index::Token| token.kind == Kind::Comment && !at_line_start(text, at);
    if under.as_ref().is_some_and(comment)
        || before.as_ref().is_some_and(|token| token.end == at && comment(token))
    {
        return Err("コメントの中には入れられません");
    }
    if index.ancestor(index.environment_at(at), is_code).is_some_and(|number| {
        // `\begin` のすぐ前は、まだ外。
        index.environments[number].span.start < at
    }) || under.is_some_and(|token| token.kind == Kind::Raw)
    {
        return Err("コードの中には入れられません");
    }
    if under.is_some_and(|token| {
        matches!(token.kind, Kind::Command | Kind::Symbol | Kind::DoubleDollar)
    }) {
        return Err("コマンドの途中には入れられません");
    }
    let math = index.math.iter().any(|math| math.span.start < at && at < math.span.end);
    match shape {
        Shape::Block | Shape::Inline if math => return Err("数式の中には入れられません"),
        Shape::InMath if !math => return Err("数式の中にカーソルを置いてください"),
        _ => {}
    }
    if shape == Shape::Block {
        let inside = index.ancestor(index.environment_at(at), |name| {
            is_tabular(name) || name.starts_with("figure") || name.starts_with("table")
        });
        if inside.is_some_and(|number| index.environments[number].span.start < at) {
            return Err("図や表の中には入れられません");
        }
        let braces = (0..next).any(|number| {
            index.tokens[number].kind == Kind::Open
                && index.mate(number).is_some_and(|mate| at <= index.tokens[mate].start)
        });
        if braces {
            return Err("「{ }」の中には入れられません");
        }
    }
    Ok(())
}

fn at_line_start(text: &str, at: usize) -> bool {
    at == 0 || text[..at].ends_with('\n')
}

/// 自分の行を持つものを、カーソルの位置に入れる。行の途中なら、そこで改行する。
/// `body` は改行で終わること。
pub fn block(document: &Document, at: usize, body: &str) -> Edit {
    let newline = document.newline();
    let line = document.line_range(document.line_of(at));
    let text = document.text();
    if text[line.start..at].trim().is_empty() {
        return Edit::insert(line.start, body);
    }
    // 行の終わりなら、いまある改行を使う。
    let body = if text[at..line.end].is_empty() && line.end < text.len() {
        body.trim_end_matches(['\r', '\n'])
    } else {
        body
    };
    Edit::insert(at, format!("{newline}{body}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::Syntax;

    const BODY: &str = "\\begin{figure}\n\\end{figure}\n";

    fn with(text: &str) -> (Document, usize, Index) {
        let at = text.find('▮').expect("カーソルがない");
        let document = Document::from_text(&text.replace('▮', ""));
        let index = Index::build(&document, &Syntax::default());
        (document, at, index)
    }

    #[test]
    fn blocks_go_to_the_cursor() {
        for (text, expected) in [
            ("▮前後\n", "[前後\n"),
            ("前▮後\n", "前\n[後\n"),
            ("前後▮\n次\n", "前後\n[次\n"),
            ("前\n▮\n後\n", "前\n[\n後\n"),
            ("前\n  ▮x\n", "前\n[  x\n"),
            ("前後▮", "前後\n["),
            ("前後\n▮", "前後\n["),
            ("▮", "["),
        ] {
            let (mut document, at, index) = with(text);
            check(&document, &index, at, Shape::Block).unwrap();
            let edit = block(&document, at, BODY);
            document.apply(vec![edit], "x").unwrap();
            assert_eq!(document.text(), expected.replace('[', BODY), "{text}");
        }
    }

    #[test]
    fn inline_goes_anywhere_in_the_text() {
        for text in ["▮前後\n", "前▮後\n", "前後▮\n", "前\n▮\n後", "前後▮", "\\section{前▮}"]
        {
            let (document, at, index) = with(text);
            assert_eq!(check(&document, &index, at, Shape::Inline), Ok(()), "{text}");
        }
    }

    #[test]
    fn refuses_where_it_would_break() {
        for text in [
            "前 % 注▮釈\n後",
            "前 % 注釈▮\n後",
            "\\begin{lstlisting}\n▮x\n\\end{lstlisting}",
            "$x▮y$",
            "\\begin{equation}\n▮x\n\\end{equation}",
            "\\documentclass{a}\n▮\n\\begin{document}\nx\n\\end{document}",
            "\\documentclass{a}\n\\begin{document}\nx\n\\end{document}\n▮",
            "\\documentclass{a}\n▮",
            "\\sec▮tion{a}",
        ] {
            let (document, at, index) = with(text);
            for shape in [Shape::Block, Shape::Inline] {
                assert!(check(&document, &index, at, shape).is_err(), "{text}");
            }
        }
        for text in [
            "\\section{前▮後}",
            "\\begin{tabular}{c}\na ▮\\\\\n\\end{tabular}",
            "\\begin{figure}\n▮\n\\end{figure}",
        ] {
            let (document, at, index) = with(text);
            assert!(check(&document, &index, at, Shape::Block).is_err(), "{text}");
        }
        // 参照は数式にも入る。環境の前後は、まだ外。
        let (document, at, index) = with("$x▮y$");
        assert_eq!(check(&document, &index, at, Shape::Reference), Ok(()));
        assert_eq!(check(&document, &index, at, Shape::InMath), Ok(()));
        for text in [
            "▮\\begin{lstlisting}\nx\n\\end{lstlisting}",
            "\\begin{equation}x\\end{equation}▮",
            "▮% 注釈\n",
        ] {
            let (document, at, index) = with(text);
            assert_eq!(check(&document, &index, at, Shape::Block), Ok(()), "{text}");
        }
    }
}
