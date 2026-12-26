//! 句読点。本文とわかる場所だけを変え、判断できない場所は数えて残す。

use std::ops::Range;

use crate::document::Edit;
use crate::index::{Index, Span, Syntax, is_code};
use crate::lexer::Kind;
use crate::project::Project;
use crate::rules::Punctuation;

/// 変える文字のある場所。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Place {
    Body,
    Heading,
    Caption,
    /// 本文と登録されたコマンドの引数。
    Argument,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub span: Span,
    pub place: Place,
    pub style: Punctuation,
}

#[derive(Clone, Debug, Default)]
pub struct Survey {
    pub found: Vec<Found>,
    /// 知らないコマンドの引数の中など、本文かどうかわからないもの。
    pub uncertain: Vec<Span>,
}

fn style_of(c: char) -> Option<Punctuation> {
    match c {
        '、' | '。' => Some(Punctuation::Kuten),
        '，' | '．' => Some(Punctuation::Comma),
        _ => None,
    }
}

fn converted(c: char, style: Punctuation) -> char {
    match (c, style) {
        ('、', Punctuation::Comma) => '，',
        ('。', Punctuation::Comma) => '．',
        ('，', Punctuation::Kuten) => '、',
        ('．', Punctuation::Kuten) => '。',
        _ => c,
    }
}

/// 引数を取らないか、引数が本文の続きになるコマンド。
fn is_plain(name: &str) -> bool {
    matches!(
        name,
        "item"
            | "par"
            | "newpage"
            | "clearpage"
            | "noindent"
            | "centering"
            | "small"
            | "large"
            | "Large"
            | "normalsize"
            | "footnotesize"
            | "bf"
            | "it"
            | "tt"
            | "gt"
            | "mc"
            | "quad"
            | "qquad"
            | "hfill"
            | "LaTeX"
            | "TeX"
            | "today"
            | "hline"
            | "toprule"
            | "midrule"
            | "bottomrule"
            | "maketitle"
            | "tableofcontents"
            | "indent"
            | "bigskip"
            | "medskip"
            | "smallskip"
            | "bfseries"
            | "itshape"
            | "ttfamily"
            | "gtfamily"
            | "mcfamily"
            | "textbar"
    )
}

/// `range` の中の句読点を、場所で分ける。
pub fn survey(text: &str, index: &Index, syntax: &Syntax, range: Range<usize>) -> Survey {
    let mut result = Survey::default();
    let body = index.body(text.len());
    let mut excluded: Vec<Span> = index.math.iter().map(|math| math.span.clone()).collect();
    // 文献の一覧は、本文とは別の書き方の決まりに従う。
    let apart = |name: &str| is_code(name) || name == "thebibliography";
    excluded.extend(index.environments.iter().filter(|e| apart(&e.name)).map(|e| e.span.clone()));
    excluded.extend(index.environments.iter().flat_map(|environment| {
        let name = environment.span.start..environment.body.start;
        [name, environment.body.end..environment.span.end]
    }));
    excluded.sort_by_key(|span| span.start);

    // 括弧の中が何かを、外から内へ重ねて持つ。
    let mut groups: Vec<(usize, Option<Place>)> = Vec::new();
    let mut at = 0;
    while at < index.tokens.len() {
        let token = index.tokens[at];
        while groups.last().is_some_and(|(end, _)| *end <= token.start) {
            groups.pop();
        }
        if token.start >= body.end {
            break;
        }
        if token.start < body.start || index.is_defined_inside(at) {
            at += 1;
            continue;
        }
        match token.kind {
            Kind::Command => {
                let name = &text[token.start + 1..token.end];
                if !is_plain(name) {
                    let allowed = syntax.text_arguments.get(name);
                    let known = known_command(name, syntax);
                    let (arguments, _) = index.arguments(text, at, 9);
                    let mut number = 0;
                    for argument in &arguments {
                        // 引数が離れていれば、続く文章の括弧かもしれないので外側に従う。
                        if !argument.optional {
                            number += 1;
                        }
                        let place = if argument.optional {
                            None
                        } else if allowed.is_some_and(|numbers| numbers.contains(&number)) {
                            Some(if syntax.headings.contains_key(name) {
                                Place::Heading
                            } else if syntax.captions.iter().any(|caption| caption == name) {
                                Place::Caption
                            } else {
                                Place::Argument
                            })
                        } else {
                            None
                        };
                        let span = argument.span.clone();
                        if place.is_none() && !known && allowed.is_none() {
                            result.uncertain.extend(marks(text, span.clone()).map(|(s, _)| s));
                        }
                        groups.push((span.end, place));
                        if place.is_none() {
                            // 中は変えないので、まとめて飛ばす。
                            at += index.tokens[at..].partition_point(|t| t.start < span.end);
                            at -= 1;
                        } else {
                            // 本文の引数は、中を普通に読む。入れ子は次の引数より先に処理する。
                            groups.pop();
                            read_argument(text, index, syntax, span, place, &excluded, &mut result);
                            at +=
                                index.tokens[at..].partition_point(|t| t.start < argument.span.end);
                            at -= 1;
                        }
                        groups.clear();
                    }
                }
            }
            Kind::Text => push_marks(text, token.span(), Place::Body, &excluded, &mut result),
            _ => {}
        }
        at += 1;
    }
    result.found.retain(|found| range.start <= found.span.start && found.span.end <= range.end);
    result.uncertain.retain(|span| range.start <= span.start && span.end <= range.end);
    result.found.sort_by_key(|found| found.span.start);
    result
}

/// 本文として扱う引数の中。ここでもコマンドの引数は同じように分ける。
fn read_argument(
    text: &str,
    index: &Index,
    syntax: &Syntax,
    span: Span,
    place: Option<Place>,
    excluded: &[Span],
    result: &mut Survey,
) {
    let place = place.unwrap_or(Place::Argument);
    let mut at = index.tokens.partition_point(|token| token.start < span.start);
    while let Some(token) = index.tokens.get(at).filter(|token| token.start < span.end) {
        match token.kind {
            Kind::Command => {
                let name = &text[token.start + 1..token.end];
                if !is_plain(name) {
                    let allowed = syntax.text_arguments.get(name);
                    let (arguments, _) = index.arguments(text, at, 9);
                    let mut number = 0;
                    let mut end = token.end;
                    for argument in arguments.iter().filter(|a| a.span.end <= span.end) {
                        number += usize::from(!argument.optional);
                        end = argument.span.end;
                        let inner = argument.span.clone();
                        if !argument.optional
                            && allowed.is_some_and(|numbers| numbers.contains(&number))
                        {
                            read_argument(
                                text,
                                index,
                                syntax,
                                inner,
                                Some(place),
                                excluded,
                                result,
                            );
                        } else if allowed.is_none() && !known_command(name, syntax) {
                            result.uncertain.extend(marks(text, inner).map(|(s, _)| s));
                        }
                    }
                    at = index.tokens.partition_point(|token| token.start < end);
                    continue;
                }
            }
            Kind::Text => push_marks(text, token.span(), place, excluded, result),
            _ => {}
        }
        at += 1;
    }
}

fn marks(text: &str, span: Span) -> impl Iterator<Item = (Span, Punctuation)> {
    text[span.clone()].char_indices().filter_map(move |(at, c)| {
        let start = span.start + at;
        Some((start..start + c.len_utf8(), style_of(c)?))
    })
}

fn push_marks(text: &str, span: Span, place: Place, excluded: &[Span], result: &mut Survey) {
    for (span, style) in marks(text, span) {
        if !excluded.iter().any(|skip| skip.start <= span.start && span.end <= skip.end) {
            result.found.push(Found { span, place, style });
        }
    }
}

/// 引数が本文ではないとわかっているコマンド。
fn known_command(name: &str, syntax: &Syntax) -> bool {
    let listed = |names: &[String]| names.iter().any(|known| known == name);
    listed(&syntax.references)
        || listed(&syntax.labels)
        || listed(&syntax.images)
        || matches!(
            name,
            "begin"
                | "end"
                | "cite"
                | "citep"
                | "citet"
                | "nocite"
                | "bibitem"
                | "input"
                | "include"
                | "includegraphics"
                | "url"
                | "nolinkurl"
                | "path"
                | "verb"
                | "lstinline"
                | "mintinline"
                | "lstinputlisting"
                | "inputminted"
                | "usepackage"
                | "setlength"
                | "addtolength"
                | "setcounter"
                | "vspace"
                | "hspace"
                | "pagestyle"
                | "thispagestyle"
                | "bibliography"
                | "bibliographystyle"
                | "captionsetup"
                | "lstset"
                | "fontsize"
                | "selectlanguage"
                | "hypersetup"
                | "color"
                | "cline"
                | "cmidrule"
                | "rule"
                | "arabic"
                | "graphicspath"
                | "pagenumbering"
        )
}

/// `style` にそろえる編集。
pub fn edits(text: &str, survey: &Survey, places: &[Place], style: Punctuation) -> Vec<Edit> {
    survey
        .found
        .iter()
        .filter(|found| found.style != style && places.contains(&found.place))
        .filter_map(|found| {
            let c = text[found.span.clone()].chars().next()?;
            Some(Edit::new(found.span.clone(), converted(c, style)))
        })
        .collect()
}

/// 入力中の置き換え（任意の機能）。
pub fn convert_typed(text: &str, style: Punctuation) -> String {
    text.chars().map(|c| converted(c, style)).collect()
}

/// 文書で多く使っている形。まだどちらもなければ `None`。
pub fn used(project: &Project) -> Option<Punctuation> {
    let (mut comma, mut kuten) = (0, 0);
    for path in project.reachable() {
        let (Some(index), Some(document)) = (project.index(&path), project.document(&path)) else {
            continue;
        };
        let text = document.text();
        for found in survey(text, &index, project.syntax(), 0..text.len()).found {
            match found.style {
                Punctuation::Comma => comma += 1,
                Punctuation::Kuten => kuten += 1,
            }
        }
    }
    match (comma, kuten) {
        (0, 0) => None,
        _ if comma >= kuten => Some(Punctuation::Comma),
        _ => Some(Punctuation::Kuten),
    }
}

pub(crate) fn diagnose<'a>(
    project: &Project,
    paths: &'a [String],
    style: Option<Punctuation>,
    mut report: impl FnMut((&'a str, Span), String),
) {
    let mut found: Vec<(&str, Found)> = Vec::new();
    for path in paths {
        let (Some(index), Some(document)) = (project.index(path), project.document(path)) else {
            continue;
        };
        let text = document.text();
        let survey = survey(text, &index, project.syntax(), 0..text.len());
        found.extend(survey.found.into_iter().map(|found| (path.as_str(), found)));
    }
    let count = |style| found.iter().filter(|(_, found)| found.style == style).count();
    let (comma, kuten) = (count(Punctuation::Comma), count(Punctuation::Kuten));
    let wrong = match style {
        Some(Punctuation::Comma) => Punctuation::Kuten,
        Some(Punctuation::Kuten) => Punctuation::Comma,
        // 混ざっているときは、少ない方を違いとして示す。
        None if comma > 0 && kuten > 0 && comma >= kuten => Punctuation::Kuten,
        None if comma > 0 && kuten > 0 => Punctuation::Comma,
        None => return,
    };
    let message = match (style, wrong) {
        (None, _) => "句読点が混ざっています",
        (_, Punctuation::Kuten) => "句読点は「，．」にします",
        (_, Punctuation::Comma) => "句読点は「、。」にします",
    };
    // 同じ直し方で全部直るので、最初の場所だけを示す。
    if let Some((path, first)) = found.into_iter().find(|(_, found)| found.style == wrong) {
        report((path, first.span), message.to_owned());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Document;

    fn convert(text: &str, style: Punctuation) -> (String, usize) {
        let mut document = Document::from_text(text);
        let syntax = Syntax::default();
        let index = Index::build(&document, &syntax);
        let survey = survey(text, &index, &syntax, 0..text.len());
        let places = [Place::Body, Place::Heading, Place::Caption, Place::Argument];
        document.apply(edits(text, &survey, &places, style), "x").unwrap();
        (document.text().to_owned(), survey.uncertain.len())
    }

    #[test]
    fn converts_text_only() {
        let text = r"\documentclass{jarticle}
\title{前置き、。}
\begin{document}
\section{目的、}本文、\textbf{太字、\ref{a、b}}。% 注釈、
$x、y$ \[ a、 \] \verb|、| \url{https://a/、} \label{l、}
\caption[短い、]{長い、\footnote{脚注。}}
\begin{equation} z、 \end{equation}
\begin{lstlisting}[caption=、]
code、
\end{lstlisting}
\unknown{わからない、} 続き。
\begin{tabular}{l}セル、\\\end{tabular}
\includegraphics[width=1cm]{図、.png}
\end{document}
後ろ、";
        let (converted, uncertain) = convert(text, Punctuation::Comma);
        assert_eq!(uncertain, 1);
        let expected = text
            .replace("目的、", "目的，")
            .replace("本文、", "本文，")
            .replace("太字、", "太字，")
            .replace("}。%", "}．%")
            .replace("長い、", "長い，")
            .replace("脚注。", "脚注．")
            .replace("続き。", "続き．")
            .replace("セル、", "セル，");
        assert_eq!(converted, expected);
    }

    #[test]
    fn converts_back_and_forth_without_loss() {
        let text = "ここに、書く。\n次、。\n";
        let (comma, _) = convert(text, Punctuation::Comma);
        assert_eq!(comma, "ここに，書く．\n次，．\n");
        assert_eq!(convert(&comma, Punctuation::Kuten).0, text);
    }

    #[test]
    fn range_limits_the_change() {
        let text = "一、\n二、\n";
        let document = Document::from_text(text);
        let syntax = Syntax::default();
        let index = Index::build(&document, &syntax);
        let survey = survey(text, &index, &syntax, 0..6);
        assert_eq!(edits(text, &survey, &[Place::Body], Punctuation::Comma).len(), 1);
    }
}
