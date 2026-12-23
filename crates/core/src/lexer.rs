//! 行ごとの字句解析。状態を行に持たせ、編集した行から状態が揃うところまでだけを解析し直す。

use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// `\section` のような、文字の名前を持つコマンド。
    Command,
    /// `\\` や `\%` や `\[`。
    Symbol,
    Open,
    Close,
    BracketOpen,
    BracketClose,
    Dollar,
    DoubleDollar,
    Ampersand,
    Space,
    Text,
    Comment,
    /// 書いたとおりに扱う部分（verbatim・`\verb`・URL の中身）。
    Raw,
    /// 空の行。段落の区切り。
    Paragraph,
}

/// 位置は行の先頭からのバイト数。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Token {
    pub kind: Kind,
    pub start: u32,
    pub end: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum State {
    #[default]
    Normal,
    /// この名前の環境の `\end` まで、書いたとおりに扱う。
    Raw(Arc<str>),
}

/// 中を解析しない環境。テンプレートで足せる。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Verbatim(pub Vec<Arc<str>>);

impl Default for Verbatim {
    fn default() -> Self {
        Self(
            [
                "verbatim",
                "verbatim*",
                "Verbatim",
                "BVerbatim",
                "LVerbatim",
                "lstlisting",
                "minted",
                "comment",
                "filecontents",
                "filecontents*",
            ]
            .map(Arc::from)
            .to_vec(),
        )
    }
}

impl Verbatim {
    fn find(&self, name: &str) -> Option<&Arc<str>> {
        self.0.iter().find(|known| &***known == name)
    }
}

pub fn lex_line(line: &str, state: &State, verbatim: &Verbatim) -> (Vec<Token>, State) {
    let mut lexer = Lexer { line, at: 0, tokens: Vec::new() };
    let end = lexer.run(state.clone(), verbatim);
    (lexer.tokens, end)
}

struct Lexer<'a> {
    line: &'a str,
    at: usize,
    tokens: Vec<Token>,
}

impl Lexer<'_> {
    fn push(&mut self, kind: Kind, end: usize) {
        if end > self.at {
            self.tokens.push(Token { kind, start: self.at as u32, end: end as u32 });
            self.at = end;
        }
    }

    fn rest(&self) -> &str {
        &self.line[self.at..]
    }

    fn run(&mut self, mut state: State, verbatim: &Verbatim) -> State {
        if state == State::Normal && self.line.trim().is_empty() {
            self.tokens.push(Token {
                kind: Kind::Paragraph,
                start: 0,
                end: self.line.len() as u32,
            });
            return state;
        }
        loop {
            if let State::Raw(name) = &state {
                let Some(found) = self.rest().find(&format!("\\end{{{name}}}")) else {
                    self.push(Kind::Raw, self.line.len());
                    return state;
                };
                self.push(Kind::Raw, self.at + found);
                state = State::Normal;
            }
            if self.at >= self.line.len() {
                return state;
            }
            if let Some(name) = self.step(verbatim) {
                state = State::Raw(name);
            }
        }
    }

    /// 1つ読む。中を解析しない環境が始まったら、その名前を返す。
    fn step(&mut self, verbatim: &Verbatim) -> Option<Arc<str>> {
        let rest = self.rest();
        let first = rest.chars().next()?;
        let single = self.at + first.len_utf8();
        match first {
            '\\' => return self.command(verbatim),
            '{' => self.push(Kind::Open, single),
            '}' => self.push(Kind::Close, single),
            '[' => self.push(Kind::BracketOpen, single),
            ']' => self.push(Kind::BracketClose, single),
            '&' => self.push(Kind::Ampersand, single),
            '%' => self.push(Kind::Comment, self.line.len()),
            '$' if rest.starts_with("$$") => self.push(Kind::DoubleDollar, self.at + 2),
            '$' => self.push(Kind::Dollar, single),
            ' ' | '\t' => {
                let length = rest.len() - rest.trim_start_matches([' ', '\t']).len();
                self.push(Kind::Space, self.at + length);
            }
            _ => {
                let length = rest
                    .find(['\\', '{', '}', '[', ']', '&', '%', '$', ' ', '\t'])
                    .unwrap_or(rest.len());
                self.push(Kind::Text, self.at + length);
            }
        }
        None
    }

    fn command(&mut self, verbatim: &Verbatim) -> Option<Arc<str>> {
        let after = &self.rest()[1..];
        let letters =
            after.find(|c: char| !(c.is_ascii_alphabetic() || c == '@')).unwrap_or(after.len());
        if letters == 0 {
            let length = after.chars().next().map_or(0, char::len_utf8);
            self.push(Kind::Symbol, self.at + 1 + length);
            return None;
        }
        let name = after[..letters].to_owned();
        self.push(Kind::Command, self.at + 1 + letters);
        match name.as_str() {
            "verb" | "lstinline" | "mintinline" => self.inline_raw(&name),
            "url" | "nolinkurl" | "path" | "href" => self.braced_raw(),
            "begin" => {
                let rest = self.rest();
                let environment = rest.strip_prefix('{')?.split('}').next()?;
                let name = verbatim.find(environment)?.clone();
                let close = self.at + 1 + environment.len();
                if self.line.as_bytes().get(close) != Some(&b'}') {
                    return None;
                }
                self.push(Kind::Open, self.at + 1);
                self.push(Kind::Text, close);
                self.push(Kind::Close, close + 1);
                // 同じ行に続く引数は、普通に読む。
                while self.rest().starts_with(['[', '{']) {
                    let closing = if self.rest().starts_with('[') { ']' } else { '}' };
                    let Some(length) = self.rest().find(closing) else { break };
                    let end = self.at + length;
                    while self.at < end {
                        self.step(verbatim);
                    }
                    self.step(verbatim);
                }
                return Some(name);
            }
            _ => {}
        }
        None
    }

    /// `\verb|…|` と `\lstinline[…]{…}`・`\mintinline{c}{…}`。
    fn inline_raw(&mut self, name: &str) {
        if self.rest().starts_with('*') {
            self.push(Kind::Text, self.at + 1);
        }
        if name != "verb" && self.rest().starts_with('[') {
            let Some(end) = self.rest().find(']') else { return };
            self.push(Kind::Raw, self.at + end + 1);
        }
        if name == "mintinline" {
            let Some(end) = self.rest().find('}').filter(|_| self.rest().starts_with('{')) else {
                return;
            };
            self.push(Kind::Raw, self.at + end + 1);
        }
        if name != "verb" && self.rest().starts_with('{') {
            return self.braced_raw();
        }
        let Some(mark) = self.rest().chars().next().filter(|c| !c.is_whitespace()) else { return };
        let body = self.at + mark.len_utf8();
        let end =
            self.line[body..].find(mark).map_or(self.line.len(), |at| body + at + mark.len_utf8());
        self.push(Kind::Raw, end);
    }

    /// 波括弧の中を、`%` も含めてそのまま1つにする。
    fn braced_raw(&mut self) {
        if !self.rest().starts_with('{') {
            return;
        }
        let mut depth = 0;
        let mut previous = ' ';
        for (at, c) in self.rest().char_indices() {
            match c {
                '{' if previous != '\\' => depth += 1,
                '}' if previous != '\\' => depth -= 1,
                _ => {}
            }
            previous = c;
            if depth == 0 {
                let close = self.at + at;
                self.push(Kind::Open, self.at + 1);
                self.push(Kind::Raw, close);
                self.push(Kind::Close, close + 1);
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(line: &str) -> Vec<(Kind, &str)> {
        let (tokens, _) = lex_line(line, &State::Normal, &Verbatim::default());
        tokens.iter().map(|t| (t.kind, &line[t.start as usize..t.end as usize])).collect()
    }

    #[test]
    fn tokens_cover_the_line_without_gaps() {
        for line in [
            r"\section{目的}% コメント",
            r"a \verb|%{| b",
            r"\url{https://example.com/a%20b?x=1&y={2}} 後",
            r"\begin{minted}[linenos=False]{c}",
            r"\\[2mm] \% $x$ & $$y$$",
            r"\",
            r"\verb",
            r"\url{閉じない",
            r"\begin{verb",
        ] {
            let (tokens, _) = lex_line(line, &State::Normal, &Verbatim::default());
            let mut at = 0;
            for token in &tokens {
                assert_eq!(token.start as usize, at, "{line}");
                at = token.end as usize;
            }
            assert_eq!(at, line.len(), "{line}");
        }
    }

    #[test]
    fn percent_in_url_and_verb_is_not_a_comment() {
        assert!(kinds(r"\url{a%20b}").contains(&(Kind::Raw, "a%20b")));
        assert!(kinds(r"\verb|%| x").contains(&(Kind::Raw, "|%|")));
        assert!(kinds(r"50\% a % b").contains(&(Kind::Comment, "% b")));
    }

    #[test]
    fn verbatim_spans_lines() {
        let names = Verbatim::default();
        let (_, state) = lex_line(r"\begin{lstlisting}[language=C]", &State::Normal, &names);
        assert_eq!(state, State::Raw("lstlisting".into()));
        let (tokens, state) = lex_line(r"int a; % \section{x}", &state, &names);
        assert_eq!(tokens.len(), 1);
        assert_eq!(tokens[0].kind, Kind::Raw);
        let (_, state) = lex_line(r"  \end{lstlisting}", &state, &names);
        assert_eq!(state, State::Normal);
    }
}
