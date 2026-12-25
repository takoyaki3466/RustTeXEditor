//! 構造の一覧。見出し・環境・ラベル・参照・数式・図表・URL・コード・読み込みを、位置と一緒に取り出す。
//!
//! 知らないコマンドや環境は、位置を持ったまま触らずに残す。

use std::collections::BTreeMap;
use std::ops::Range;

use crate::document::Document;
use crate::lexer::{Kind, Verbatim};

pub type Span = Range<usize>;

/// 認識するコマンド。標準のものに、テンプレートで宣言したものを足す。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Syntax {
    pub headings: BTreeMap<String, u8>,
    pub references: Vec<String>,
    pub labels: Vec<String>,
    pub images: Vec<String>,
    pub captions: Vec<String>,
    pub figures: Vec<String>,
    pub tables: Vec<String>,
    /// 引数を本文として扱ってよいコマンドと、その引数の番号（1 から）。
    pub text_arguments: BTreeMap<String, Vec<usize>>,
    pub verbatim: Verbatim,
}

impl Default for Syntax {
    fn default() -> Self {
        let strings = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect();
        let headings = [
            ("part", 0),
            ("chapter", 1),
            ("section", 2),
            ("subsection", 3),
            ("subsubsection", 4),
            ("paragraph", 5),
            ("subparagraph", 6),
        ];
        let mut text_arguments: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for name in [
            "caption",
            "subcaption",
            "footnote",
            "footnotetext",
            "textbf",
            "textit",
            "textgt",
            "textmc",
            "textsf",
            "textrm",
            "textsl",
            "emph",
            "underline",
            "title",
            "author",
            "marginpar",
            "mbox",
            "textsuperscript",
            "textsubscript",
            "part",
            "chapter",
            "section",
            "subsection",
            "subsubsection",
            "paragraph",
            "subparagraph",
        ] {
            text_arguments.insert(name.to_owned(), vec![1]);
        }
        text_arguments.insert("href".to_owned(), vec![2]);
        text_arguments.insert("textcolor".to_owned(), vec![2]);
        text_arguments.insert("multicolumn".to_owned(), vec![3]);
        text_arguments.insert("multirow".to_owned(), vec![3]);
        Self {
            headings: headings.map(|(name, level)| (name.to_owned(), level)).into(),
            references: strings(&[
                "ref", "eqref", "pageref", "autoref", "nameref", "cref", "Cref", "subref", "vref",
            ]),
            labels: strings(&["label"]),
            images: strings(&["includegraphics"]),
            captions: strings(&["caption", "subcaption", "captionof"]),
            figures: strings(&["figure", "figure*", "wrapfigure", "SCfigure"]),
            tables: strings(&["table", "table*", "wraptable"]),
            text_arguments,
            verbatim: Verbatim::default(),
        }
    }
}

const MATH: &[&str] = &[
    "equation",
    "equation*",
    "align",
    "align*",
    "gather",
    "gather*",
    "multline",
    "multline*",
    "eqnarray",
    "eqnarray*",
    "displaymath",
    "math",
    "alignat",
    "alignat*",
    "flalign",
    "flalign*",
];

const TABULAR: &[&str] = &[
    "tabular",
    "tabular*",
    "tabularx",
    "tabulary",
    "array",
    "longtable",
    "supertabular",
    "tblr",
    "xltabular",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Token {
    pub kind: Kind,
    pub start: usize,
    pub end: usize,
}

impl Token {
    pub fn span(&self) -> Span {
        self.start..self.end
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Argument {
    /// 括弧の中だけの範囲。
    pub span: Span,
    pub optional: bool,
}

impl Argument {
    pub fn outer(&self) -> Span {
        self.span.start - 1..self.span.end + 1
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Heading {
    pub command: String,
    pub level: u8,
    pub starred: bool,
    pub title: Span,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Environment {
    pub name: String,
    pub arguments: Vec<Argument>,
    /// `\begin` から `\end{…}` まで。
    pub span: Span,
    /// 引数の後ろから `\end` の前まで。
    pub body: Span,
    pub parent: Option<usize>,
}

/// 名前と、その名前の範囲、コマンド全体の範囲。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Named {
    pub command: String,
    pub name: String,
    pub name_span: Span,
    pub span: Span,
    pub environment: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MathKind {
    Inline,
    Display,
    Environment,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Math {
    pub kind: MathKind,
    pub span: Span,
    pub body: Span,
    pub environment: Option<usize>,
}

/// 引数を取るコマンド1つ。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Call {
    pub name: String,
    pub arguments: Vec<Argument>,
    pub span: Span,
    pub environment: Option<usize>,
}

impl Call {
    pub fn required(&self, number: usize) -> Option<&Argument> {
        self.arguments.iter().filter(|argument| !argument.optional).nth(number)
    }

    pub fn optional(&self) -> Option<&Argument> {
        self.arguments.iter().find(|argument| argument.optional)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Problem {
    UnclosedBrace(Span),
    ExtraBrace(Span),
    UnclosedEnvironment { name: String, span: Span },
    ExtraEnd { name: String, span: Span },
    UnclosedMath(Span),
}

#[derive(Clone, Debug, Default)]
pub struct Index {
    pub tokens: Vec<Token>,
    /// 対になる括弧の番号。
    mates: Vec<Option<usize>>,
    /// コマンドの定義の中。
    defined: Vec<bool>,
    pub headings: Vec<Heading>,
    pub environments: Vec<Environment>,
    pub labels: Vec<Named>,
    pub references: Vec<Named>,
    pub citations: Vec<Named>,
    pub bib_items: Vec<Named>,
    pub images: Vec<Call>,
    pub captions: Vec<Call>,
    /// `\input`・`\include`・`\lstinputlisting`・`\inputminted`・`\bibliography` など。
    pub inputs: Vec<Call>,
    pub urls: Vec<Call>,
    pub packages: Vec<Named>,
    pub class: Option<Call>,
    pub math: Vec<Math>,
    /// `\captionsetup`・`\setlength`・`\lstset` など、設定を変えるコマンド。
    pub settings: Vec<Call>,
    /// 文書の中で定義しているコマンドの名前。
    pub definitions: Vec<Named>,
    pub problems: Vec<Problem>,
}

pub fn is_tabular(name: &str) -> bool {
    TABULAR.contains(&name)
}

pub fn is_math(name: &str) -> bool {
    MATH.contains(&name)
}

pub fn is_code(name: &str) -> bool {
    matches!(name, "lstlisting" | "minted")
}

impl Index {
    pub fn build(document: &Document, syntax: &Syntax) -> Self {
        let mut index = Self::default();
        for line in 0..document.line_count() {
            let start = document.line_range(line).start;
            index.tokens.extend(document.tokens(line).iter().map(|token| Token {
                kind: token.kind,
                start: start + token.start as usize,
                end: start + token.end as usize,
            }));
        }
        let count = index.tokens.len();
        index.mates = vec![None; count];
        index.defined = vec![false; count];
        index.match_pairs(document.text());
        Builder { index: &mut index, text: document.text(), syntax }.run();
        index
    }

    pub fn is_defined_inside(&self, token: usize) -> bool {
        self.defined[token]
    }

    pub fn mate(&self, token: usize) -> Option<usize> {
        self.mates[token]
    }

    /// この位置を含む、いちばん内側の環境。
    pub fn environment_at(&self, at: usize) -> Option<usize> {
        self.environments
            .iter()
            .enumerate()
            .filter(|(_, environment)| environment.span.start <= at && at < environment.span.end)
            .min_by_key(|(_, environment)| environment.span.len())
            .map(|(number, _)| number)
    }

    /// 名前が条件に合う、いちばん内側の祖先（自分を含む）。
    pub fn ancestor(&self, mut from: Option<usize>, test: impl Fn(&str) -> bool) -> Option<usize> {
        while let Some(number) = from {
            let environment = &self.environments[number];
            if test(&environment.name) {
                return Some(number);
            }
            from = environment.parent;
        }
        None
    }

    /// 本文の範囲。`\begin{document}` のないファイルは全体を本文とみなす。
    pub fn body(&self, length: usize) -> Span {
        self.environments
            .iter()
            .find(|environment| environment.name == "document")
            .map_or(if self.class.is_some() { length..length } else { 0..length }, |document| {
                document.body.clone()
            })
    }

    pub fn has_package(&self, name: &str) -> bool {
        self.packages.iter().any(|package| package.name == name)
    }

    /// 括弧と環境の対応を取る。間違いがあっても、そこだけを問題にして続ける。
    fn match_pairs(&mut self, text: &str) {
        enum Open {
            Brace(usize),
            Begin { environment: usize },
        }
        let mut stack: Vec<Open> = Vec::new();
        let mut at = 0;
        while at < self.tokens.len() {
            let token = self.tokens[at];
            let word = &text[token.span()];
            match token.kind {
                Kind::Command if definition(word).is_some() => {
                    let end = self.skip_definition(text, at);
                    self.defined[at + 1..end].fill(true);
                    at = end;
                    continue;
                }
                Kind::Command if word == "\\begin" || word == "\\end" => {
                    if let Some((name, next)) = self.environment_name(text, at) {
                        let parent = stack.iter().rev().find_map(|open| match open {
                            Open::Begin { environment } => Some(*environment),
                            Open::Brace(_) => None,
                        });
                        let end = self.tokens[next - 1].end;
                        if word == "\\begin" {
                            stack.push(Open::Begin { environment: self.environments.len() });
                            self.environments.push(Environment {
                                name,
                                arguments: Vec::new(),
                                span: token.start..end,
                                body: end..text.len(),
                                parent,
                            });
                        } else {
                            self.close_environment(&name, token.start..end, |environments| {
                                let found = stack.iter().rposition(|open| {
                                    matches!(open, Open::Begin { environment }
                                        if environments[*environment].name == name)
                                })?;
                                let mut dropped = Vec::new();
                                for open in stack.drain(found + 1..) {
                                    dropped.push(match open {
                                        Open::Brace(brace) => (true, brace),
                                        Open::Begin { environment } => (false, environment),
                                    });
                                }
                                let Some(Open::Begin { environment }) = stack.pop() else {
                                    return None;
                                };
                                Some((environment, dropped))
                            });
                        }
                        at = next;
                        continue;
                    }
                }
                Kind::Open => stack.push(Open::Brace(at)),
                Kind::Close => {
                    if let Some(Open::Brace(open)) = stack.last() {
                        self.mates[*open] = Some(at);
                        self.mates[at] = Some(*open);
                        stack.pop();
                    } else {
                        self.problems.push(Problem::ExtraBrace(token.span()));
                    }
                }
                _ => {}
            }
            at += 1;
        }
        for open in stack {
            match open {
                Open::Brace(brace) => {
                    self.problems.push(Problem::UnclosedBrace(self.tokens[brace].span()));
                }
                Open::Begin { environment } => self.unclosed(environment, text.len()),
            }
        }
    }

    fn close_environment(
        &mut self,
        name: &str,
        span: Span,
        find: impl FnOnce(&[Environment]) -> Option<(usize, Vec<(bool, usize)>)>,
    ) {
        let Some((number, dropped)) = find(&self.environments) else {
            self.problems.push(Problem::ExtraEnd { name: name.to_owned(), span });
            return;
        };
        for (brace, which) in dropped {
            if brace {
                self.problems.push(Problem::UnclosedBrace(self.tokens[which].span()));
            } else {
                self.unclosed(which, span.start);
            }
        }
        let environment = &mut self.environments[number];
        environment.body.end = span.start;
        environment.span.end = span.end;
    }

    fn unclosed(&mut self, number: usize, end: usize) {
        let environment = &mut self.environments[number];
        self.problems.push(Problem::UnclosedEnvironment {
            name: environment.name.clone(),
            span: environment.span.clone(),
        });
        environment.body.end = end.max(environment.body.start);
        environment.span.end = environment.body.end;
    }

    /// `\begin` の後ろの `{名前}`。次の字句の番号も返す。
    fn environment_name(&mut self, text: &str, at: usize) -> Option<(String, usize)> {
        let open = self.skip_blank(at + 1);
        if self.tokens.get(open)?.kind != Kind::Open {
            return None;
        }
        let close = (open + 1..self.tokens.len().min(open + 6))
            .find(|next| self.tokens[*next].kind == Kind::Close)?;
        self.mates[open] = Some(close);
        self.mates[close] = Some(open);
        let name = text[self.tokens[open].end..self.tokens[close].start].trim().to_owned();
        Some((name, close + 1))
    }

    pub fn skip_blank(&self, mut at: usize) -> usize {
        while self.tokens.get(at).is_some_and(|t| matches!(t.kind, Kind::Space | Kind::Comment)) {
            at += 1;
        }
        at
    }

    /// 深さだけを数えて、閉じ括弧の次へ進む。
    fn skip_group(&mut self, open: usize) -> usize {
        let mut opened = Vec::new();
        for at in open..self.tokens.len() {
            match self.tokens[at].kind {
                Kind::Open => opened.push(at),
                Kind::Close => {
                    if let Some(open) = opened.pop() {
                        self.mates[open] = Some(at);
                        self.mates[at] = Some(open);
                    }
                    if opened.is_empty() {
                        return at + 1;
                    }
                }
                _ => {}
            }
        }
        self.problems.push(Problem::UnclosedBrace(self.tokens[open].span()));
        open + 1
    }

    /// 定義の終わりの次の番号。中の `\begin` や `\section` を文書の構造に数えないため。
    fn skip_definition(&mut self, text: &str, at: usize) -> usize {
        let Some(shape) = definition(&text[self.tokens[at].span()]) else { return at + 1 };
        let mut next = self.skip_blank(at + 1);
        let name_token = |index: &Self, token: usize| {
            let token = index.tokens.get(token)?;
            (token.kind == Kind::Command).then(|| token.span())
        };
        let record = |index: &mut Self, span: Option<Span>, end: usize| {
            if let Some(name_span) = span {
                index.definitions.push(Named {
                    command: text[index.tokens[at].span()][1..].to_owned(),
                    name: text[name_span.clone()].trim_start_matches('\\').to_owned(),
                    name_span,
                    span: index.tokens[at].start..index.tokens[end - 1].end,
                    environment: None,
                });
            }
        };
        match shape {
            Shape::Let => {
                let name = name_token(self, next);
                let end = (next + 2).min(self.tokens.len());
                record(self, name, end);
                end
            }
            Shape::Def => {
                let name = name_token(self, next);
                while next < self.tokens.len()
                    && !matches!(self.tokens[next].kind, Kind::Open | Kind::Paragraph)
                {
                    next += 1;
                }
                let end = if self.tokens.get(next).is_some_and(|t| t.kind == Kind::Open) {
                    self.skip_group(next)
                } else {
                    next
                };
                record(self, name, end);
                end
            }
            Shape::Groups(count) => {
                let mut left = count;
                let mut name = None;
                let mut end = at + 1;
                while left > 0 {
                    next = self.skip_blank(next);
                    let Some(token) = self.tokens.get(next).copied() else { break };
                    match token.kind {
                        Kind::Text if &text[token.span()] == "*" => next += 1,
                        Kind::BracketOpen => {
                            while next < self.tokens.len()
                                && !matches!(
                                    self.tokens[next].kind,
                                    Kind::BracketClose | Kind::Paragraph
                                )
                            {
                                next += 1;
                            }
                            next += 1;
                        }
                        Kind::Open => {
                            if left == count {
                                name = Some(next + 1);
                            }
                            next = self.skip_group(next);
                            left -= 1;
                        }
                        Kind::Command if left == count => {
                            name = Some(next);
                            next += 1;
                            left -= 1;
                        }
                        _ => break,
                    }
                    end = next.min(self.tokens.len());
                }
                let name = name.and_then(|token| {
                    let token = self.tokens.get(token)?;
                    matches!(token.kind, Kind::Command | Kind::Text).then(|| token.span())
                });
                record(self, name, end);
                end
            }
        }
    }

    /// コマンドの引数を読む。`limit` は必須の引数の数。
    pub fn arguments(&self, text: &str, command: usize, limit: usize) -> (Vec<Argument>, usize) {
        let mut arguments = Vec::new();
        let mut next = command + 1;
        let mut required = 0;
        if self.tokens.get(next).is_some_and(|t| {
            t.kind == Kind::Text && text[t.span()].starts_with('*') && t.end - t.start == 1
        }) {
            next += 1;
        }
        loop {
            let at = self.skip_blank(next);
            let Some(token) = self.tokens.get(at) else { break };
            match token.kind {
                Kind::BracketOpen if required < limit => {
                    let Some(close) = self.closing_bracket(at) else { break };
                    arguments.push(Argument {
                        span: token.end..self.tokens[close].start,
                        optional: true,
                    });
                    next = close + 1;
                }
                Kind::Open if required < limit => {
                    let Some(close) = self.mates[at] else { break };
                    arguments.push(Argument {
                        span: token.end..self.tokens[close].start,
                        optional: false,
                    });
                    required += 1;
                    next = close + 1;
                }
                _ => break,
            }
        }
        (arguments, next)
    }

    fn closing_bracket(&self, open: usize) -> Option<usize> {
        let mut at = open + 1;
        let mut depth = 0;
        while let Some(token) = self.tokens.get(at) {
            match token.kind {
                Kind::BracketOpen => depth += 1,
                Kind::BracketClose if depth == 0 => return Some(at),
                Kind::BracketClose => depth -= 1,
                Kind::Open => at = self.mates[at]?,
                Kind::Close | Kind::Paragraph => return None,
                _ => {}
            }
            at += 1;
        }
        None
    }
}

enum Shape {
    Groups(usize),
    Def,
    Let,
}

/// 定義するコマンドの形。
fn definition(word: &str) -> Option<Shape> {
    Some(match word {
        "\\newcommand"
        | "\\renewcommand"
        | "\\providecommand"
        | "\\DeclareRobustCommand"
        | "\\DeclareMathOperator"
        | "\\newtheorem" => Shape::Groups(2),
        "\\newenvironment" | "\\renewenvironment" => Shape::Groups(3),
        "\\NewDocumentCommand" | "\\RenewDocumentCommand" => Shape::Groups(3),
        "\\patchcmd" => Shape::Groups(5),
        "\\def" | "\\gdef" | "\\edef" | "\\xdef" => Shape::Def,
        "\\let" => Shape::Let,
        _ => return None,
    })
}

struct Builder<'a> {
    index: &'a mut Index,
    text: &'a str,
    syntax: &'a Syntax,
}

impl Builder<'_> {
    fn run(&mut self) {
        self.environment_arguments();
        // 開始位置の順に並んでいるので、いまいる環境をたどれる。
        let mut inside: Vec<usize> = Vec::new();
        let mut upcoming = 0;
        let mut math: Option<(Kind, usize)> = None;
        let mut at = 0;
        while at < self.index.tokens.len() {
            let token = self.index.tokens[at];
            while inside
                .last()
                .is_some_and(|number| self.index.environments[*number].span.end <= token.start)
            {
                inside.pop();
            }
            while self
                .index
                .environments
                .get(upcoming)
                .is_some_and(|environment| environment.span.start <= token.start)
            {
                inside.push(upcoming);
                upcoming += 1;
            }
            let environment = inside.last().copied();
            if self.index.defined[at] {
                at += 1;
                continue;
            }
            match token.kind {
                Kind::Dollar | Kind::DoubleDollar => match math {
                    Some((kind, start)) if kind == token.kind => {
                        let kind =
                            if kind == Kind::Dollar { MathKind::Inline } else { MathKind::Display };
                        self.math(kind, start, at, environment);
                        math = None;
                    }
                    // `$$` は、中身のないインライン数式のこともある。
                    Some((Kind::Dollar, start)) => {
                        self.math(MathKind::Inline, start, at, environment);
                        math = Some((Kind::Dollar, at));
                    }
                    Some(_) => {}
                    None => math = Some((token.kind, at)),
                },
                Kind::Paragraph => {
                    if let Some((_, start)) = math.take() {
                        let span = self.index.tokens[start].span();
                        self.index.problems.push(Problem::UnclosedMath(span));
                    }
                }
                Kind::Symbol => match &self.text[token.span()] {
                    "\\[" | "\\(" => {
                        let display = &self.text[token.span()] == "\\[";
                        let closing = if display { "\\]" } else { "\\)" };
                        let end = (at + 1..self.index.tokens.len())
                            .take_while(|next| self.index.tokens[*next].kind != Kind::Paragraph)
                            .find(|next| &self.text[self.index.tokens[*next].span()] == closing);
                        if let Some(end) = end {
                            let kind = if display { MathKind::Display } else { MathKind::Inline };
                            self.math(kind, at, end, environment);
                        } else {
                            self.index.problems.push(Problem::UnclosedMath(token.span()));
                        }
                    }
                    _ => {}
                },
                Kind::Command => self.command(at, environment),
                _ => {}
            }
            at += 1;
        }
        if let Some((_, start)) = math {
            let span = self.index.tokens[start].span();
            self.index.problems.push(Problem::UnclosedMath(span));
        }
        for (number, environment) in self.index.environments.iter().enumerate() {
            if MATH.contains(&environment.name.as_str()) {
                self.index.math.push(Math {
                    kind: MathKind::Environment,
                    span: environment.span.clone(),
                    body: environment.body.clone(),
                    environment: Some(number),
                });
            }
        }
        self.index.math.sort_by_key(|math| math.span.start);
    }

    fn math(&mut self, kind: MathKind, start: usize, end: usize, environment: Option<usize>) {
        let (start, end) = (self.index.tokens[start], self.index.tokens[end]);
        self.index.math.push(Math {
            kind,
            span: start.start..end.end,
            body: start.end..end.start,
            environment,
        });
    }

    fn environment_arguments(&mut self) {
        let mut at = 0;
        for number in 0..self.index.environments.len() {
            let start = self.index.environments[number].span.start;
            at += self.index.tokens[at..].partition_point(|token| token.start < start);
            let name = &self.index.environments[number].name;
            let limit = match name.as_str() {
                "tabular*" | "tabularx" | "tabulary" | "xltabular" | "wrapfigure" | "wraptable"
                | "alignat" | "alignat*" | "multicols" => 2,
                "tabular" | "array" | "longtable" | "supertabular" | "minted" | "minipage"
                | "thebibliography" | "tblr" => 1,
                _ => 0,
            };
            let open = self.index.skip_blank(at + 1);
            let Some(close) = self.index.mates.get(open).copied().flatten() else { continue };
            let (arguments, next) = if limit == 0 {
                // 必須の引数がない環境は、`[…]` だけを読む。
                let bracket = close + 1;
                match self.index.tokens.get(bracket).map(|token| token.kind) {
                    Some(Kind::BracketOpen) => match self.index.closing_bracket(bracket) {
                        Some(end) => {
                            let span = self.index.tokens[bracket].end..self.index.tokens[end].start;
                            (vec![Argument { span, optional: true }], end + 1)
                        }
                        None => continue,
                    },
                    _ => continue,
                }
            } else {
                self.index.arguments(self.text, close, limit)
            };
            let end = self.index.tokens[next - 1].end;
            let environment = &mut self.index.environments[number];
            if end <= environment.body.end {
                environment.body.start = end;
                environment.arguments = arguments;
            }
        }
    }

    fn command(&mut self, at: usize, environment: Option<usize>) {
        let token = self.index.tokens[at];
        let name = &self.text[token.start + 1..token.end];
        let contains = |names: &[String]| names.iter().any(|known| known == name);
        let call = |index: &Index, limit: usize| {
            let (arguments, next) = index.arguments(self.text, at, limit);
            Call {
                name: name.to_owned(),
                span: token.start..index.tokens[next - 1].end,
                arguments,
                environment,
            }
        };

        if let Some(level) = self.syntax.headings.get(name) {
            let call = call(self.index, 1);
            if let Some(title) = call.required(0) {
                self.index.headings.push(Heading {
                    command: name.to_owned(),
                    level: *level,
                    starred: self.text[token.end..].starts_with('*'),
                    title: title.span.clone(),
                    span: call.span,
                });
            }
            return;
        }
        if contains(&self.syntax.labels) {
            return self.named(call(self.index, 1), |index| &mut index.labels);
        }
        if contains(&self.syntax.references) {
            return self.named(call(self.index, 1), |index| &mut index.references);
        }
        if contains(&self.syntax.images) {
            let call = call(self.index, 1);
            return self.push(call, |index| &mut index.images);
        }
        if contains(&self.syntax.captions) {
            let call = call(self.index, if name == "captionof" { 2 } else { 1 });
            return self.push(call, |index| &mut index.captions);
        }
        match name {
            "cite" | "citep" | "citet" | "nocite" => {
                self.named(call(self.index, 1), |index| &mut index.citations);
            }
            "bibitem" => self.named(call(self.index, 1), |index| &mut index.bib_items),
            "usepackage" | "RequirePackage" => {
                self.named(call(self.index, 1), |index| &mut index.packages);
            }
            "documentclass" => {
                let call = call(self.index, 1);
                if call.required(0).is_some() && self.index.class.is_none() {
                    self.index.class = Some(call);
                }
            }
            "input" | "include" | "subfile" | "bibliography" | "addbibresource"
            | "lstinputlisting" | "verbatiminput" => {
                let call = call(self.index, 1);
                self.push(call, |index| &mut index.inputs);
            }
            "inputminted" => {
                let call = call(self.index, 2);
                self.push(call, |index| &mut index.inputs);
            }
            "url" | "nolinkurl" => {
                let call = call(self.index, 1);
                self.push(call, |index| &mut index.urls);
            }
            "href" => {
                let call = call(self.index, 2);
                self.push(call, |index| &mut index.urls);
            }
            "captionsetup" | "lstset" | "setminted" | "graphicspath" | "hypersetup" => {
                let call = call(self.index, 1);
                self.push(call, |index| &mut index.settings);
            }
            "setlength" | "addtolength" | "setcounter" | "lstdefinestyle" => {
                let call = call(self.index, 2);
                self.push(call, |index| &mut index.settings);
            }
            _ => {}
        }
    }

    fn push(&mut self, call: Call, list: impl FnOnce(&mut Index) -> &mut Vec<Call>) {
        if call.required(0).is_some() {
            list(self.index).push(call);
        }
    }

    /// `\ref{a,b}` のように、コンマで並べた名前を1つずつにする。
    fn named(&mut self, call: Call, list: impl FnOnce(&mut Index) -> &mut Vec<Named>) {
        let Some(argument) = call.required(0) else { return };
        let mut start = argument.span.start;
        let mut found = Vec::new();
        for part in self.text[argument.span.clone()].split(',') {
            let name = part.trim();
            let lead = part.len() - part.trim_start().len();
            if !name.is_empty() && !name.contains('#') {
                found.push(Named {
                    command: call.name.clone(),
                    name: name.to_owned(),
                    name_span: start + lead..start + lead + name.len(),
                    span: call.span.clone(),
                    environment: call.environment,
                });
            }
            start += part.len() + 1;
        }
        list(self.index).extend(found);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index(text: &str) -> Index {
        Index::build(&Document::from_text(text), &Syntax::default())
    }

    #[test]
    fn finds_the_basic_elements() {
        let text = r"\documentclass[a4paper]{jarticle}
\usepackage[dvipdfmx]{graphicx}
\begin{document}
\section{目的}\label{sec:a}
\subsection*{細目}
\ref{sec:a}、\cite{b, c}、$x$ と \(y\)
\begin{figure}[h]
  \includegraphics[width=1cm]{a.png}
  \caption{図 \ref{sec:a}}\label{fig:a}
\end{figure}
\begin{equation}\label{eq:a} x \end{equation}
\input{sub}\url{https://a.b/%20}
\end{document}
";
        let index = index(text);
        assert_eq!(index.problems, []);
        assert_eq!(&text[index.headings[0].title.clone()], "目的");
        assert!(index.headings[1].starred);
        let labels: Vec<_> = index.labels.iter().map(|label| label.name.as_str()).collect();
        assert_eq!(labels, ["sec:a", "fig:a", "eq:a"]);
        assert_eq!(index.references.len(), 2);
        assert_eq!(index.citations.len(), 2);
        assert_eq!(&text[index.citations[1].name_span.clone()], "c");
        assert_eq!(index.math.len(), 3);
        assert_eq!(index.images.len(), 1);
        let figure = index.images[0].environment.unwrap();
        assert_eq!(index.environments[figure].name, "figure");
        assert_eq!(&text[index.environments[figure].arguments[0].span.clone()], "h");
        assert_eq!(index.inputs.len(), 1);
        assert_eq!(&text[index.urls[0].required(0).unwrap().span.clone()], "https://a.b/%20");
        assert!(index.has_package("graphicx"));
    }

    #[test]
    fn definitions_are_not_structure() {
        let text = r"\renewcommand\section{\@startsection{section}{1}}
\renewcommand{\thesection}{I-1-\arabic{section}}
\newcommand{\fref}[1]{図\ref{#1}}
\def\tref#1{\textgt{表\ \ref{#1}}}
\newenvironment{memo}[1][x]{\begin{center}}{\end{center}}
\patchcmd{\thebibliography}{\section*{\refname}}{\section{\refname}}{}{}
\section{本物}
";
        let index = index(text);
        assert_eq!(index.problems, []);
        assert_eq!(index.headings.len(), 1);
        assert!(index.references.is_empty());
        assert!(index.environments.is_empty());
        let names: Vec<_> = index.definitions.iter().map(|named| named.name.as_str()).collect();
        assert_eq!(names, ["section", "thesection", "fref", "tref", "memo", "thebibliography"]);
    }

    #[test]
    fn broken_parts_do_not_hide_the_rest() {
        let text = "\\section{a}\n\\begin{itemize}\n\\textbf{開いたまま\n\\end{itemize}\n\\begin{table}\n\\section{b}\n$x\n\n\\section{c}\n}\n\\end{foo}\n";
        let index = index(text);
        assert_eq!(index.headings.len(), 3);
        assert_eq!(index.problems.len(), 5, "{:?}", index.problems);
    }

    #[test]
    fn commented_and_verbatim_text_is_ignored() {
        let text = "% \\section{a}\n\\begin{lstlisting}\n\\section{b} {\n\\end{lstlisting}\n\\verb|\\label{x}|\n";
        let index = index(text);
        assert_eq!(index.headings.len(), 0);
        assert_eq!(index.labels.len(), 0);
        assert_eq!(index.problems, []);
    }

    #[test]
    fn arguments_may_span_lines_and_comments() {
        let text = "\\includegraphics[%\n  width=1cm]% x\n  {a.png}\n";
        let index = index(text);
        assert_eq!(&text[index.images[0].required(0).unwrap().span.clone()], "a.png");
    }
}
