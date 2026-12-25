//! 数式を部品の木に分け、元の文字のまま書き戻す。
//!
//! どの部品も、ソースに書かれていた文字をそのまま持つ。直していない所は1バイトも変わらない。
//! 部品に分けられないものは、ソースのままの1つの枠（`Kind::Raw`）にする。

use std::collections::BTreeSet;

use crate::index::{Math, MathKind};
pub use crate::outline::Formula as Shape;
use crate::symbols;
use crate::words::{COMMANDS, ENVIRONMENTS};

/// 定型の中で、これから埋める所。
pub const HOLE: char = '▮';
/// 空の枠を組むときの四角。パッケージが要らない書き方にする。
const SQUARE: &str = "{\\framebox{\\rule{0pt}{1ex}\\rule{.6ex}{0pt}}}";
/// これより深い入れ子は、部品に分けない。
const DEEPEST: usize = 40;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// 1つの文字か記号。
    Atom,
    /// 空白とコメント。画面には出さない。
    Space,
    /// 読めない部分。ソースのまま出す。
    Raw,
    /// `\label{…}`。画面には出さない。
    Label,
    /// `{…}`。
    Group,
    Fraction,
    /// 線のない分数の形（二項係数）。
    Binomial,
    Root,
    /// 上や下に付ける印。
    Accent,
    /// 書体を変える。
    Style,
    /// 数式の中の文章。
    Text,
    Upper,
    Lower,
    /// 上に重ねる、下に重ねる。
    Over,
    Under,
    /// `\left( … \right)`。
    Fence,
    /// 行列や複数行。
    Grid,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slot {
    pub open: String,
    pub row: Vec<Node>,
    pub close: String,
    /// 空のままでは加えられない。
    pub required: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    pub kind: Kind,
    /// 命令、または文字そのもの。
    pub head: String,
    pub slots: Vec<Slot>,
    pub tail: String,
}

impl Node {
    pub fn leaf(kind: Kind, head: impl Into<String>) -> Self {
        Self { kind, head: head.into(), slots: Vec::new(), tail: String::new() }
    }

    fn frame(kind: Kind, head: impl Into<String>, slots: Vec<Slot>) -> Self {
        Self { kind, head: head.into(), slots, tail: String::new() }
    }

    pub fn is_visible(&self) -> bool {
        !matches!(self.kind, Kind::Space | Kind::Label)
    }

    /// `\` と `*` を除いた命令の名前。
    pub fn command(&self) -> &str {
        let name = self.head.strip_prefix('\\').unwrap_or("");
        &name[..name.len() - name.trim_start_matches(|c: char| c.is_ascii_alphabetic()).len()]
    }

    /// 上下に範囲を置く大きな記号か。
    pub fn takes_limits(&self) -> bool {
        self.kind == Kind::Atom
            && matches!(
                self.command(),
                "sum"
                    | "prod"
                    | "coprod"
                    | "bigcup"
                    | "bigcap"
                    | "lim"
                    | "max"
                    | "min"
                    | "sup"
                    | "inf"
                    | "limsup"
                    | "liminf"
            )
    }

    /// 画面に出す文字と、斜体にするか。
    pub fn sign(&self) -> (String, bool) {
        let name = self.command();
        if self.head.starts_with("\\big") || self.head.starts_with("\\Big") {
            return (delimiter(&self.head[1 + name.len()..]).to_owned(), false);
        }
        if name.is_empty() {
            let sign = match self.head.as_str() {
                "-" => "−",
                "*" => "∗",
                "'" => "′",
                "\\|" => "‖",
                "\\," | "\\:" | "\\;" | "\\ " | "~" => " ",
                "\\!" => "",
                head => head.strip_prefix('\\').unwrap_or(head),
            };
            let letter = sign.chars().next().is_some_and(|c| c.is_ascii_alphabetic());
            return (sign.to_owned(), letter);
        }
        let sign = match name {
            "sum" => "∑",
            "prod" => "∏",
            "coprod" => "∐",
            "int" => "∫",
            "iint" => "∬",
            "iiint" => "∭",
            "oint" => "∮",
            "bigcup" => "⋃",
            "bigcap" => "⋂",
            "langle" => "⟨",
            "rangle" => "⟩",
            "lvert" | "rvert" | "vert" => "|",
            "lVert" | "rVert" | "Vert" => "‖",
            "quad" => "  ",
            "qquad" => "    ",
            _ => match symbols::find(name) {
                Some(symbol) => {
                    let greek = symbol.group == symbols::Group::Greek
                        && name.starts_with(|c: char| c.is_ascii_lowercase());
                    return (symbol.sign.to_owned(), greek);
                }
                None => name,
            },
        };
        (sign.to_owned(), false)
    }

    /// 括弧の左右の形。
    pub fn fences(&self) -> (&str, &str) {
        let after = |text: &'_ str, word: &str| text.trim().strip_prefix(word).map(str::len);
        let left = after(&self.head, "\\left").map_or("", |n| &self.head[self.head.len() - n..]);
        let tail = self.tail.trim_end();
        let right = after(tail, "\\right").map_or("", |n| &tail[tail.len() - n..]);
        (delimiter(left), delimiter(right))
    }

    /// 行列の種類、または複数行の環境の名前。式の一番外側の複数行では空。
    pub fn environment(&self) -> &str {
        let name = self.head.strip_prefix("\\begin{").and_then(|rest| rest.split('}').next());
        name.unwrap_or("")
    }

    /// 行ごとの、枠の番号の範囲。
    pub fn lines(&self) -> Vec<std::ops::Range<usize>> {
        let mut lines = Vec::new();
        let mut start = 0;
        for (number, slot) in self.slots.iter().enumerate() {
            if slot.close.starts_with("\\\\") || number + 1 == self.slots.len() {
                lines.push(start..number + 1);
                start = number + 1;
            }
        }
        lines
    }
}

fn delimiter(text: &str) -> &str {
    match text.trim() {
        "." | "" => "",
        "\\{" | "\\lbrace" => "{",
        "\\}" | "\\rbrace" => "}",
        "\\|" | "\\Vert" | "\\lVert" | "\\rVert" => "‖",
        "\\vert" | "\\lvert" | "\\rvert" => "|",
        "\\langle" => "⟨",
        "\\rangle" => "⟩",
        "\\lfloor" => "⌊",
        "\\rfloor" => "⌋",
        "\\lceil" => "⌈",
        "\\rceil" => "⌉",
        other => other,
    }
}

impl Slot {
    fn new(open: impl Into<String>, row: Vec<Node>, close: impl Into<String>) -> Self {
        Self { open: open.into(), row, close: close.into(), required: false }
    }

    pub fn is_blank(&self) -> bool {
        !self.row.iter().any(Node::is_visible)
    }
}

// ---- 書き出し ----

pub fn write(row: &[Node]) -> String {
    let mut out = String::new();
    write_row(&mut out, row, false);
    out
}

/// 空の枠を四角にして書く。見た目を組むときに使う。
pub fn write_with_squares(row: &[Node]) -> String {
    let mut out = String::new();
    write_row(&mut out, row, true);
    out
}

fn write_row(out: &mut String, row: &[Node], squares: bool) {
    for node in row {
        push(out, &node.head);
        for slot in &node.slots {
            let blank = slot.required && slot.is_blank();
            // 括弧なしの引数は、1つの文字のときだけ、そのまま書ける。
            let mut visible = slot.row.iter().filter(|node| node.is_visible());
            let single = matches!((visible.next(), visible.next()),
                (Some(only), None) if only.kind == Kind::Atom && only.slots.is_empty());
            let bare = node.kind != Kind::Grid
                && node.kind != Kind::Fence
                && !slot.open.ends_with(['{', '['])
                && !single;
            push(out, &slot.open);
            if bare {
                out.push('{');
            }
            write_row(out, &slot.row, squares);
            if blank && squares {
                push(out, SQUARE);
            }
            if bare {
                out.push('}');
            }
            push(out, &slot.close);
        }
        push(out, &node.tail);
    }
}

/// 命令の名前の後ろに英字が続くなら、間を空ける。
fn push(out: &mut String, piece: &str) {
    if piece.starts_with(|c: char| c.is_ascii_alphabetic()) {
        let head = out.trim_end_matches(|c: char| c.is_ascii_alphabetic());
        let slashes = head.len() - head.trim_end_matches('\\').len();
        if head.len() < out.len() && slashes % 2 == 1 {
            out.push(' ');
        }
    }
    out.push_str(piece);
}

// ---- 読み取り ----

/// 数式の中身を読む。`lines` なら、`&` と `\\` で分けた複数行として読む。
pub fn parse(text: &str, lines: bool) -> Vec<Node> {
    let mut reader = Reader { text, at: 0, depth: 0 };
    let row = if lines {
        reader.grid(Stop::End).map(|slots| {
            let mut grid = Node::frame(Kind::Grid, "", slots);
            settle_tail(&mut grid);
            vec![grid]
        })
    } else {
        reader.row(Stop::End, false, false)
    };
    let row = row.filter(|row| reader.at == text.len() && write(row) == text);
    let raw = || {
        let inner = text.trim();
        let start = text.len() - text.trim_start().len();
        let pieces = [
            (Kind::Space, &text[..start]),
            (Kind::Raw, inner),
            (Kind::Space, &text[start + inner.len()..]),
        ];
        let pieces = pieces.into_iter().filter(|(_, text)| !text.is_empty());
        pieces.map(|(kind, text)| Node::leaf(kind, text)).collect()
    };
    row.unwrap_or_else(raw)
}

/// 定型を読む。`HOLE` の所は、埋めなければならない空の枠にする。
pub fn template(text: &str) -> Vec<Node> {
    fn open(row: &mut [Node]) {
        for node in row {
            for slot in &mut node.slots {
                let before = slot.row.len();
                slot.row.retain(|node| !node.head.starts_with(HOLE));
                slot.required = slot.row.len() < before;
                open(&mut slot.row);
            }
        }
    }
    let mut row = parse(text, false);
    open(&mut row);
    row
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stop {
    Brace,
    Bracket,
    Right,
    Environment,
    End,
}

struct Reader<'a> {
    text: &'a str,
    at: usize,
    depth: usize,
}

const GRIDS: &[&str] = &[
    "matrix",
    "pmatrix",
    "bmatrix",
    "Bmatrix",
    "vmatrix",
    "Vmatrix",
    "smallmatrix",
    "cases",
    "dcases",
    "aligned",
    "alignedat",
    "gathered",
    "split",
    "array",
];

fn kind_of(name: &str) -> Option<(Kind, usize)> {
    Some(match name {
        "frac" | "dfrac" | "tfrac" | "cfrac" => (Kind::Fraction, 2),
        "binom" | "dbinom" | "tbinom" => (Kind::Binomial, 2),
        "sqrt" => (Kind::Root, 1),
        "vec" | "bar" | "hat" | "tilde" | "dot" | "ddot" | "check" | "breve" | "acute"
        | "grave" | "overline" | "underline" | "widehat" | "widetilde" | "overrightarrow"
        | "overleftarrow" | "overbrace" | "underbrace" => (Kind::Accent, 1),
        "mathrm" | "mathbf" | "mathit" | "mathcal" | "mathbb" | "mathsf" | "mathtt"
        | "mathfrak" | "boldsymbol" | "bm" | "operatorname" => (Kind::Style, 1),
        "text" | "mbox" | "textrm" | "textbf" | "textit" => (Kind::Text, 1),
        "overset" | "stackrel" => (Kind::Over, 2),
        "underset" => (Kind::Under, 2),
        _ => return None,
    })
}

impl<'a> Reader<'a> {
    fn rest(&self) -> &'a str {
        &self.text[self.at..]
    }

    fn take(&mut self, length: usize) -> &'a str {
        let taken = &self.text[self.at..self.at + length];
        self.at += length;
        taken
    }

    /// 次にある命令の長さ。`\` だけの命令は、次の1文字まで。
    fn control(&self) -> usize {
        let rest = &self.rest()[1..];
        let letters = rest.bytes().take_while(u8::is_ascii_alphabetic).count();
        1 + if letters > 0 { letters } else { rest.chars().next().map_or(0, char::len_utf8) }
    }

    /// 空白とコメント。
    fn blank(&mut self) -> &'a str {
        let start = self.at;
        loop {
            let rest = self.rest();
            let spaces = rest.len() - rest.trim_start().len();
            self.at += spaces;
            if !self.rest().starts_with('%') {
                break;
            }
            self.at += self.rest().find('\n').map_or(self.rest().len(), |end| end + 1);
        }
        &self.text[start..self.at]
    }

    fn is_at(&self, stop: Stop) -> bool {
        let rest = self.rest();
        let word = |word: &str| {
            rest.strip_prefix(word)
                .is_some_and(|rest| !rest.starts_with(|c: char| c.is_ascii_alphabetic()))
        };
        match stop {
            Stop::Brace => rest.starts_with('}'),
            Stop::Bracket => rest.starts_with(']'),
            Stop::Right => word("\\right"),
            Stop::Environment => word("\\end"),
            Stop::End => rest.is_empty(),
        }
    }

    /// `stop` の手前まで読む。
    fn row(&mut self, stop: Stop, cells: bool, text: bool) -> Option<Vec<Node>> {
        self.depth += 1;
        if self.depth > DEEPEST {
            return None;
        }
        let mut row = Vec::new();
        loop {
            let rest = self.rest();
            if self.is_at(stop) || cells && (rest.starts_with('&') || rest.starts_with("\\\\")) {
                self.depth -= 1;
                return Some(row);
            }
            row.push(self.item(text)?);
        }
    }

    fn item(&mut self, text: bool) -> Option<Node> {
        let rest = self.rest();
        let first = rest.chars().next()?;
        if first == '%' || !text && first.is_whitespace() {
            return Some(Node::leaf(Kind::Space, self.blank()));
        }
        match first {
            '}' => None,
            '{' => {
                let start = self.at;
                self.at += 1;
                let row = self.row(Stop::Brace, false, text)?;
                self.at += 1;
                // 中の `\over` は、枠の全体を分数に変える。
                let old = |node: &Node| {
                    matches!(node.command(), "over" | "atop" | "choose" | "brace" | "brack")
                };
                if row.iter().any(old) {
                    return Some(Node::leaf(Kind::Raw, &self.text[start..self.at]));
                }
                Some(Node::frame(Kind::Group, "", vec![Slot::new("{", row, "}")]))
            }
            '^' | '_' if !text => {
                let start = self.at;
                let head = self.take(1);
                match self.argument(false) {
                    Some(slot) => {
                        let kind = if head == "^" { Kind::Upper } else { Kind::Lower };
                        Some(Node::frame(kind, head, vec![slot]))
                    }
                    None => {
                        self.at = start;
                        Some(self.raw())
                    }
                }
            }
            '\\' => {
                let start = self.at;
                let depth = self.depth;
                self.command().or_else(|| {
                    (self.at, self.depth) = (start, depth);
                    Some(self.raw())
                })
            }
            '$' => {
                let end = rest[1..].find('$').map_or(1, |end| end + 2);
                Some(Node::leaf(Kind::Raw, self.take(end)))
            }
            '&' => Some(Node::leaf(Kind::Raw, self.take(1))),
            c if c.is_whitespace() => {
                let length = rest.len() - rest.trim_start().len();
                Some(Node::leaf(Kind::Atom, self.take(length)))
            }
            c => Some(Node::leaf(Kind::Atom, self.take(c.len_utf8()))),
        }
    }

    /// 命令の引数。`{…}` か、1つの文字。
    fn argument(&mut self, text: bool) -> Option<Slot> {
        let blank = self.blank().to_owned();
        let rest = self.rest();
        if rest.starts_with('{') {
            self.at += 1;
            let row = self.row(Stop::Brace, false, text)?;
            self.at += 1;
            return Some(Slot::new(blank + "{", row, "}"));
        }
        if rest.is_empty() || rest.starts_with(['}', '&', '^', '_', '$', ']']) {
            return None;
        }
        let node = self.item(text)?;
        (node.kind == Kind::Atom).then(|| Slot::new(blank, vec![node], ""))
    }

    fn command(&mut self) -> Option<Node> {
        let head = self.take(self.control());
        let name = &head[1..];
        if name.is_empty() {
            return None;
        }
        if head == "\\\\" {
            return Some(Node::leaf(Kind::Raw, head));
        }
        if !name.starts_with(|c: char| c.is_ascii_alphabetic()) {
            return Some(Node::leaf(Kind::Atom, head));
        }
        if let Some((kind, count)) = kind_of(name) {
            let start = self.at - head.len();
            if name == "operatorname" && self.rest().starts_with('*') {
                self.at += 1;
            }
            let head = &self.text[start..self.at];
            let mut slots = Vec::new();
            if kind == Kind::Root {
                let before = self.at;
                let blank = self.blank().to_owned();
                if self.rest().starts_with('[') {
                    self.at += 1;
                    let row = self.row(Stop::Bracket, false, false)?;
                    self.at += 1;
                    slots.push(Slot::new(blank + "[", row, "]"));
                } else {
                    self.at = before;
                }
            }
            for _ in 0..count {
                slots.push(self.argument(kind == Kind::Text)?);
            }
            return Some(Node::frame(kind, head, slots));
        }
        match name {
            "label" => {
                self.blank();
                self.group()?;
                None.or_else(|| {
                    let start = self.text[..self.at].rfind("\\label")?;
                    Some(Node::leaf(Kind::Label, &self.text[start..self.at]))
                })
            }
            "left" => {
                let start = self.at - head.len();
                self.fence()?;
                let head = &self.text[start..self.at];
                let row = self.row(Stop::Right, false, false)?;
                let start = self.at;
                self.at += "\\right".len();
                self.fence()?;
                let tail = self.text[start..self.at].to_owned();
                let slots = vec![Slot::new("", row, "")];
                Some(Node { kind: Kind::Fence, head: head.to_owned(), slots, tail })
            }
            "big" | "Big" | "bigg" | "Bigg" | "bigl" | "bigr" | "Bigl" | "Bigr" | "biggl"
            | "biggr" | "Biggl" | "Biggr" | "bigm" | "Bigm" => {
                let start = self.at - head.len();
                self.fence()?;
                Some(Node::leaf(Kind::Atom, &self.text[start..self.at]))
            }
            "begin" => {
                let start = self.at - head.len();
                let environment = self.group()?;
                let environment = &environment[1..environment.len() - 1];
                if !GRIDS.contains(&environment) {
                    return None;
                }
                if matches!(environment, "array" | "alignedat" | "aligned" | "gathered")
                    && self.rest().starts_with('[')
                {
                    self.at += self.rest().find(']')? + 1;
                }
                if matches!(environment, "array" | "alignedat") {
                    self.blank();
                    self.group()?;
                }
                let head = self.text[start..self.at].to_owned();
                let slots = self.grid(Stop::Environment)?;
                let start = self.at;
                self.at += "\\end".len();
                let closing = self.group()?;
                if &closing[1..closing.len() - 1] != environment {
                    return None;
                }
                let tail = self.text[start..self.at].to_owned();
                let mut grid = Node { kind: Kind::Grid, head, slots, tail };
                settle_tail(&mut grid);
                Some(grid)
            }
            "sum" | "prod" | "coprod" | "int" | "iint" | "iiint" | "oint" | "lim" | "limsup"
            | "liminf" | "bigcup" | "bigcap" | "langle" | "rangle" | "lvert" | "rvert"
            | "lVert" | "rVert" | "vert" | "Vert" | "quad" | "qquad" => {
                Some(Node::leaf(Kind::Atom, head))
            }
            _ => symbols::find(name).map(|_| Node::leaf(Kind::Atom, head)),
        }
    }

    /// 括弧の形。1文字か、1つの命令。
    fn fence(&mut self) -> Option<()> {
        self.blank();
        let first = self.rest().chars().next()?;
        self.at += if first == '\\' { self.control() } else { first.len_utf8() };
        (!matches!(first, '{' | '}' | '$' | '&')).then_some(())
    }

    /// `{…}` を、中を読まずにとばす。
    fn group(&mut self) -> Option<&'a str> {
        let start = self.at;
        if !self.rest().starts_with('{') {
            return None;
        }
        let mut depth = 0;
        loop {
            let rest = self.rest();
            match rest.chars().next()? {
                '\\' => self.at += self.control(),
                '%' => _ = self.blank(),
                c => {
                    self.at += c.len_utf8();
                    depth += i32::from(c == '{') - i32::from(c == '}');
                    if depth == 0 {
                        return Some(&self.text[start..self.at]);
                    }
                }
            }
        }
    }

    /// 読めない命令。続く引数も1つにまとめる。
    fn raw(&mut self) -> Node {
        let start = self.at;
        let first = self.rest().chars().next().map_or(0, char::len_utf8);
        if !self.rest().starts_with('\\') {
            self.at += first;
            return Node::leaf(Kind::Raw, &self.text[start..self.at]);
        }
        let name = self.take(self.control());
        if name == "\\begin"
            && let Some(environment) = self.group()
            && let Some(end) = closing(self.rest(), environment)
        {
            self.at += end;
            return Node::leaf(Kind::Raw, &self.text[start..self.at]);
        }
        if name.len() > 1 && name.is_char_boundary(2) && name.as_bytes()[1].is_ascii_alphabetic() {
            if self.rest().starts_with('*') {
                self.at += 1;
            }
            let mut grouped = false;
            loop {
                let before = self.at;
                // 必須の引数の後ろの `[` は、数式の括弧とみなす。
                if !grouped && self.rest().starts_with('[') {
                    match self.rest().find(']') {
                        Some(end) if !self.rest()[..end].contains(['{', '}', '\\', '\n']) => {
                            self.at += end + 1;
                        }
                        _ => break,
                    }
                } else if self.group().is_none() {
                    self.at = before;
                    break;
                } else {
                    grouped = true;
                }
            }
        }
        Node::leaf(Kind::Raw, &self.text[start..self.at])
    }

    fn grid(&mut self, stop: Stop) -> Option<Vec<Slot>> {
        let mut slots = Vec::new();
        loop {
            let row = self.row(stop, true, false)?;
            let start = self.at;
            let more = !self.is_at(stop);
            if more && self.rest().starts_with('&') {
                self.at += 1;
            } else if more {
                self.at += 2;
                if self.rest().starts_with('*') {
                    self.at += 1;
                }
                if self.rest().starts_with('[') {
                    self.at += self.rest().find(']')? + 1;
                }
            }
            slots.push(Slot::new("", row, &self.text[start..self.at]));
            if !more {
                return Some(slots);
            }
        }
    }
}

/// `environment`（`{名前}`）を閉じる `\end` の終わり。同じ名前の入れ子をとばす。
fn closing(text: &str, environment: &str) -> Option<usize> {
    let (open, close) = (format!("\\begin{environment}"), format!("\\end{environment}"));
    let (mut at, mut depth) = (0, 1);
    loop {
        let end = at + text[at..].find(&close)?;
        depth += text[at..end].matches(&open).count();
        depth -= 1;
        at = end + close.len();
        if depth == 0 {
            return Some(at);
        }
    }
}

/// 最後の `\\` の後ろに何もなければ、行に数えない。
fn settle_tail(grid: &mut Node) {
    let count = grid.slots.len();
    if count > 1
        && grid.slots[count - 1].is_blank()
        && grid.slots[count - 2].close.starts_with("\\\\")
        && let Some(last) = grid.slots.pop()
    {
        grid.tail.insert_str(0, &write(&last.row));
    }
}

// ---- 式の全体 ----

/// 前後の区切りも含めた式。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Formula {
    pub shape: Shape,
    open: String,
    close: String,
    pub body: Vec<Node>,
}

const PLAIN: &[&str] = &["equation*", "displaymath"];

impl Formula {
    /// 何も入っていない式。
    pub fn blank(shape: Shape, newline: &str) -> Self {
        let mut formula =
            Self { shape: Shape::Inline, open: "$".into(), close: "$".into(), body: Vec::new() };
        formula.set_shape(shape, newline);
        formula
    }

    pub fn read(text: &str, math: &Math, environment: Option<&str>) -> Self {
        let body = &text[math.body.clone()];
        let name = environment.filter(|_| math.kind == MathKind::Environment);
        let shape = match (math.kind, name) {
            (MathKind::Inline, _) | (_, Some("math")) => Shape::Inline,
            (_, Some("equation")) => Shape::Numbered,
            (MathKind::Display, _) => Shape::Display,
            (_, Some(name)) if PLAIN.contains(&name) => Shape::Display,
            _ => Shape::Aligned,
        };
        Self {
            shape,
            open: text[math.span.start..math.body.start].to_owned(),
            close: text[math.body.end..math.span.end].to_owned(),
            body: parse(body, shape == Shape::Aligned),
        }
    }

    pub fn write(&self) -> String {
        format!("{}{}{}", self.open, write(&self.body), self.close)
    }

    /// 形を変える。中身はそのまま移す。
    pub fn set_shape(&mut self, shape: Shape, newline: &str) {
        if self.shape == shape && !(self.body.is_empty() && shape != Shape::Inline) {
            return;
        }
        let label = self.label().map(str::to_owned);
        let body = std::mem::take(&mut self.body);
        let mut inner = trimmed(body);
        // 一番外側の複数行は、ほかの形では `aligned` に入れる。
        if self.shape == Shape::Aligned && shape != Shape::Aligned {
            let bare = matches!(inner.as_slice(), [only] if only.kind == Kind::Grid && only.head.is_empty());
            if bare && inner[0].slots.len() == 1 {
                inner = trimmed(inner.remove(0).slots.remove(0).row);
            } else if bare {
                inner[0].head = "\\begin{aligned}".into();
                inner[0].tail.push_str("\\end{aligned}");
            }
        }
        let indent = format!("{newline}  ");
        let (open, close) = match shape {
            Shape::Inline => ("$".into(), "$".into()),
            Shape::Display => ("\\[".into(), "\\]".into()),
            Shape::Numbered => ("\\begin{equation}".to_owned(), "\\end{equation}".to_owned()),
            Shape::Aligned => ("\\begin{align}".into(), "\\end{align}".into()),
        };
        self.body = match shape {
            Shape::Inline => inner,
            Shape::Aligned => {
                let mut row = vec![Node::leaf(Kind::Space, indent)];
                let nested = matches!(inner.as_slice(), [only] if only.kind == Kind::Grid && only.environment() == "aligned");
                let mut grid = if nested {
                    let mut grid = inner.remove(0);
                    (grid.head, grid.tail) = (String::new(), String::new());
                    if let Some(first) = grid.slots.first_mut() {
                        let kept = std::mem::take(&mut first.row).into_iter();
                        let kept = kept.skip_while(|node| node.kind == Kind::Space);
                        first.row = row.into_iter().chain(kept).collect();
                    }
                    grid
                } else {
                    let required = inner.is_empty();
                    row.append(&mut inner);
                    let slot = Slot { required, ..Slot::new("", row, "") };
                    Node::frame(Kind::Grid, "", vec![slot])
                };
                if let Some(last) = grid.slots.last_mut() {
                    if !last.is_blank() {
                        last.row = trimmed_end(std::mem::take(&mut last.row));
                    }
                    last.row.push(Node::leaf(Kind::Space, newline));
                }
                vec![grid]
            }
            _ => {
                let mut row = vec![Node::leaf(Kind::Space, indent)];
                row.append(&mut inner);
                row.push(Node::leaf(Kind::Space, newline));
                row
            }
        };
        (self.open, self.close, self.shape) = (open, close, shape);
        if matches!(shape, Shape::Numbered | Shape::Aligned) {
            self.set_label(label.as_deref());
        } else {
            self.set_label(None);
        }
    }

    pub fn label(&self) -> Option<&str> {
        fn find(row: &[Node]) -> Option<&str> {
            row.iter().find_map(|node| match node.kind {
                Kind::Label => node.head.split_once('{')?.1.strip_suffix('}'),
                _ => node.slots.iter().find_map(|slot| find(&slot.row)),
            })
        }
        find(&self.body)
    }

    pub fn set_label(&mut self, label: Option<&str>) {
        fn change(row: &mut Vec<Node>, label: Option<&str>) -> bool {
            if let Some(at) = row.iter().position(|node| node.kind == Kind::Label) {
                match label {
                    Some(label) => row[at].head = format!("\\label{{{label}}}"),
                    None => {
                        row.remove(at);
                        // ラベルだけの行を残さない。
                        if at > 0
                            && row[at - 1].kind == Kind::Space
                            && row.get(at).is_none_or(|next| next.kind == Kind::Space)
                        {
                            row.remove(at - 1);
                        }
                    }
                }
                return true;
            }
            row.iter_mut()
                .any(|node| node.slots.iter_mut().any(|slot| change(&mut slot.row, label)))
        }
        let label = label.filter(|label| !label.is_empty());
        if self.label() == label || change(&mut self.body, label) {
            return;
        }
        let Some(label) = label else { return };
        let label = Node::leaf(Kind::Label, format!("\\label{{{label}}}"));
        match self.body.first_mut() {
            Some(grid) if grid.kind == Kind::Grid && grid.head.is_empty() => {
                if let Some(first) = grid.slots.first_mut() {
                    first.row.insert(0, label);
                }
            }
            _ => self.body.insert(0, label),
        }
    }

    /// 空のままの、埋めなければならない枠があるか。
    pub fn is_unfilled(&self) -> bool {
        fn any(row: &[Node]) -> bool {
            row.iter().any(|node| {
                node.slots.iter().any(|slot| slot.required && slot.is_blank() || any(&slot.row))
            })
        }
        !self.body.iter().any(Node::is_visible) || any(&self.body)
    }

    /// 組んで見せるための式。ラベルと番号は付けない。
    pub fn sample(&self) -> String {
        let mut copy = self.clone();
        while copy.label().is_some() {
            copy.set_label(None);
        }
        let mut body = write_with_squares(&trimmed(copy.body.clone()));
        if !copy.body.iter().any(Node::is_visible) {
            body = SQUARE.into();
        }
        let named = copy.open.strip_prefix("\\begin{").and_then(|rest| rest.split('}').next());
        match (copy.shape, named) {
            (Shape::Inline, _) => format!("${body}$"),
            (Shape::Aligned, Some(name)) if !name.ends_with('*') => {
                let open = copy.open.replacen(name, &format!("{name}*"), 1);
                format!("{open}{body}\\end{{{name}*}}")
            }
            (Shape::Aligned, _) => format!("{}{body}{}", copy.open, copy.close),
            _ => format!("\\[{body}\\]"),
        }
    }

    /// 使っている命令と環境に要るパッケージ。
    pub fn packages(&self) -> BTreeSet<&'static str> {
        fn collect(row: &[Node], found: &mut BTreeSet<&'static str>) {
            for node in row {
                let name = node.command();
                let environment = node.environment();
                let word = if environment.is_empty() {
                    COMMANDS.iter().find(|word| word.name == name).map(|word| word.package)
                } else {
                    let known = ENVIRONMENTS.iter().find(|word| word.name == environment);
                    known
                        .map(|word| word.package)
                        .or(Some("amsmath"))
                        .filter(|_| environment != "array")
                };
                let symbol = symbols::find(name).map(|symbol| symbol.package);
                found.extend(word.into_iter().chain(symbol).filter(|name| !name.is_empty()));
                for slot in &node.slots {
                    collect(&slot.row, found);
                }
            }
        }
        let mut found = BTreeSet::new();
        collect(&self.body, &mut found);
        if self.shape == Shape::Aligned && !self.open.contains("eqnarray") {
            found.insert("amsmath");
        }
        if self.open.contains("equation*") {
            found.insert("amsmath");
        }
        found
    }
}

fn trimmed_end(mut row: Vec<Node>) -> Vec<Node> {
    while row.last().is_some_and(|node| node.kind == Kind::Space) {
        row.pop();
    }
    row
}

fn trimmed(row: Vec<Node>) -> Vec<Node> {
    let row = trimmed_end(row);
    row.into_iter().skip_while(|node| node.kind == Kind::Space).collect()
}

// ---- 定型と構造 ----

/// 名前、画面に出す式、入れる式。
pub struct Pattern {
    pub name: &'static str,
    /// ボタンに出す短い形。
    pub sign: &'static str,
    pub source: &'static str,
}

const fn pattern(name: &'static str, sign: &'static str, source: &'static str) -> Pattern {
    Pattern { name, sign, source }
}

/// そのまま枠を埋めれば式になるもの。
pub const READY: &[Pattern] = &[
    pattern("微分", "dy/dx", "\\frac{d{▮}}{d{▮}}"),
    pattern("偏微分", "∂f/∂x", "\\frac{\\partial{▮}}{\\partial{▮}}"),
    pattern("定積分", "∫ₐᵇ f dx", "\\int_{▮}^{▮}{▮}\\,d{▮}"),
    pattern("総和", "∑ aᵢ", "\\sum_{i={▮}}^{▮}{▮}"),
    pattern("極限", "lim f", "\\lim_{x\\to{▮}}{▮}"),
    pattern("平均", "x̄ = 1/n ∑", "\\bar{▮}=\\frac{1}{▮}\\sum_{i=1}^{▮}{▮}"),
    pattern("ベクトル", "a⃗ = (x, y)", "\\vec{▮}=\\left({▮},{▮}\\right)"),
    pattern("連立方程式", "{ = , =", "\\left\\{\\begin{array}{l}▮\\\\▮\\end{array}\\right."),
    pattern("場合分け", "f = {", "{▮}=\\begin{cases}▮&▮\\\\▮&▮\\end{cases}"),
];

pub const PARTS: &[Pattern] = &[
    pattern("分数", "a/b", "\\frac{▮}{▮}"),
    pattern("根号", "√", "\\sqrt{▮}"),
    pattern("n乗根", "ⁿ√", "\\sqrt[▮]{▮}"),
    pattern("上付き", "xⁿ", "^{▮}"),
    pattern("下付き", "xₙ", "_{▮}"),
    pattern("総和", "∑", "\\sum_{▮}^{▮}"),
    pattern("総乗", "∏", "\\prod_{▮}^{▮}"),
    pattern("積分", "∫", "\\int_{▮}^{▮}"),
    pattern("不定積分", "∫ dx", "\\int{▮}\\,d{▮}"),
    pattern("二重積分", "∬", "\\iint_{▮}"),
    pattern("周回積分", "∮", "\\oint_{▮}"),
    pattern("極限", "lim", "\\lim_{▮}"),
    pattern("丸括弧", "( )", "\\left(▮\\right)"),
    pattern("角括弧", "[ ]", "\\left[▮\\right]"),
    pattern("波括弧", "{ }", "\\left\\{▮\\right\\}"),
    pattern("絶対値", "| |", "\\left|▮\\right|"),
    pattern("ノルム", "‖ ‖", "\\left\\|▮\\right\\|"),
    pattern("矢印の付いた文字", "a⃗", "\\vec{▮}"),
    pattern("上に線", "x̄", "\\bar{▮}"),
    pattern("上に長い線", "AB̅", "\\overline{▮}"),
    pattern("上に山形", "x̂", "\\hat{▮}"),
    pattern("上に波線", "x̃", "\\tilde{▮}"),
    pattern("上に点", "ẋ", "\\dot{▮}"),
    pattern("上に2つの点", "ẍ", "\\ddot{▮}"),
    pattern("二項係数", "(n k)", "\\binom{▮}{▮}"),
    pattern("太字", "𝐱", "\\mathbf{▮}"),
    pattern("立体の文字", "x", "\\mathrm{▮}"),
    pattern("黒板太字", "ℝ", "\\mathbb{▮}"),
    pattern("筆記体", "ℒ", "\\mathcal{▮}"),
    pattern("文章", "あ", "\\text{▮}"),
    pattern("上に重ねる", "a over =", "\\overset{▮}{▮}"),
    pattern("下に重ねる", "= under a", "\\underset{▮}{▮}"),
];

/// 「よく使う」に出す、`PARTS` の名前と記号の命令。
pub const COMMON_PARTS: &[&str] = &["分数", "根号", "上付き", "下付き", "総和", "積分", "丸括弧"];
pub const COMMON_SYMBOLS: &[&str] = &[
    "times", "cdot", "pm", "leq", "geq", "neq", "approx", "to", "infty", "partial", "alpha",
    "beta", "theta", "lambda", "mu", "pi", "sigma", "omega", "Delta", "sin", "cos", "log",
];

/// 行と列の数を決めた行列。
pub fn matrix(environment: &str, rows: usize, columns: usize) -> String {
    let row = vec!["▮"; columns.max(1)].join("&");
    let rows = vec![row; rows.max(1)].join("\\\\");
    format!("\\begin{{{environment}}}{rows}\\end{{{environment}}}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Document;
    use crate::index::{Index, Syntax};

    fn kinds(text: &str) -> Vec<Kind> {
        parse(text, false).iter().map(|node| node.kind).collect()
    }

    pub fn read(text: &str) -> Formula {
        let document = Document::from_text(text);
        let index = Index::build(&document, &Syntax::default());
        let math = &index.math[0];
        let name = math.environment.map(|number| index.environments[number].name.as_str());
        Formula::read(text, math, name)
    }

    #[test]
    fn everything_is_written_back() {
        let samples = [
            "",
            " x + 1 ",
            "\\frac12 + \\frac{a}b\\frac \\alpha\\beta",
            "x_i^2+x_{i,j}^{\\prime}+x^\\alpha y",
            "\\sqrt[3]{x}\\sqrt x",
            "\\left(\\frac{1}{2}\\right.\\left\\{a\\right\\}",
            "\\begin{pmatrix}1&2\\\\[2mm] 3&4\\\\\n\\end{pmatrix}",
            "\\begin{array}{c|c}1&2\\end{array}\\begin{unknown}a&b\\end{unknown}",
            "a % 注釈 { $ \n + b",
            "\\myown[2]{x}{y}z \\R \\foo",
            "{a \\over b}{\\bf x}",
            "\\text{ただし $x$ は 正}\\mbox{a b}",
            "\\frac",
            "x^",
            "}{",
            "\\left( x",
            "\\begin{cases}x\\end{matrix}",
            "a & b \\\\ c",
            "\\",
            "日本語 \\ \\, \\%",
            "\\label{eq:a} x",
            "x''_n",
        ];
        for text in samples {
            assert_eq!(write(&parse(text, false)), text);
            assert_eq!(write(&parse(text, true)), text);
        }
        // 記号をでたらめに並べても、変わらず、落ちない。
        let pieces = [
            "{",
            "}",
            "\\frac",
            "^",
            "_",
            "&",
            "\\\\",
            "x",
            "1",
            " ",
            "\n",
            "%",
            "$",
            "\\left(",
            "\\right)",
            "\\begin{pmatrix}",
            "\\end{pmatrix}",
            "[",
            "]",
            "\\alpha",
            "\\foo",
            "あ",
            "\\sqrt",
            "\\text",
            "\\label{a}",
            "\\",
        ];
        let mut seed = 7_u64;
        for _ in 0..20_000 {
            let mut text = String::new();
            for _ in 0..12 {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                text.push_str(pieces[(seed >> 33) as usize % pieces.len()]);
            }
            assert_eq!(write(&parse(&text, false)), text);
            assert_eq!(write(&parse(&text, true)), text);
        }
        let deep = "{".repeat(5000) + &"}".repeat(5000);
        assert_eq!(write(&parse(&deep, false)), deep);
    }

    #[test]
    fn parts_are_recognised() {
        use Kind::*;
        assert_eq!(kinds("\\frac{1}{2}x_i"), [Fraction, Atom, Lower]);
        assert_eq!(kinds("\\foo{a}[b]"), [Raw, Atom, Atom, Atom]);
        assert_eq!(kinds("\\foo[b]{a}\\alpha"), [Raw, Atom]);
        assert_eq!(kinds("{a\\over b}"), [Raw]);
        assert_eq!(kinds("\\begin{pmatrix}1\\end{pmatrix}"), [Grid]);
        assert_eq!(kinds("\\begin{foo}\\begin{foo}\\end{foo}\\end{foo}x"), [Raw, Atom]);
        assert_eq!(kinds("\\left[x\\right]"), [Fence]);
        assert_eq!(parse("\\left\\{x\\right.", false)[0].fences(), ("{", ""));
        let grid = &parse("a&b\\\\c&d\\\\\n", true)[0];
        assert_eq!(grid.lines(), [0..2, 2..4]);
    }

    #[test]
    fn edited_arguments_get_braces() {
        let mut row = parse("\\frac12", false);
        row[0].slots[0].row = parse("a", false);
        assert_eq!(write(&row), "\\frac a2");
        row[0].slots[1].row = parse("x+1", false);
        assert_eq!(write(&row), "\\frac a{x+1}");
        let mut row = parse("\\alpha", false);
        row.extend(parse("x", false));
        assert_eq!(write(&row), "\\alpha x");
        assert_eq!(write(&parse("\\\\ab", false)), "\\\\ab");
    }

    #[test]
    fn templates_have_holes_and_symbols_are_known() {
        for pattern in READY.iter().chain(PARTS) {
            let row = template(pattern.source);
            let formula = Formula { body: row, ..Formula::blank(Shape::Inline, "\n") };
            assert!(formula.is_unfilled(), "{}", pattern.name);
            assert!(!formula.write().contains(HOLE), "{}", pattern.name);
            assert!(formula.body.iter().all(|node| node.kind != Kind::Raw), "{}", pattern.name);
        }
        assert!(COMMON_PARTS.iter().all(|name| PARTS.iter().any(|part| part.name == *name)));
        assert!(COMMON_SYMBOLS.iter().all(|name| symbols::find(name).is_some()));
        let row = template(&matrix("pmatrix", 2, 3));
        assert_eq!(row[0].slots.len(), 6);
        assert!(row[0].slots.iter().all(|slot| slot.required && slot.is_blank()));
    }

    #[test]
    fn shapes_change_around_the_same_body() {
        let source = "\\begin{equation}\n  y=x \\label{eq:a}\n\\end{equation}";
        let mut formula = read(source);
        assert_eq!((formula.shape, formula.label()), (Shape::Numbered, Some("eq:a")));
        assert_eq!(formula.write(), source);
        formula.set_label(Some("eq:b"));
        assert_eq!(formula.write(), source.replace("eq:a", "eq:b"));
        formula.set_shape(Shape::Aligned, "\n");
        assert_eq!(formula.write(), "\\begin{align}\n  y=x \\label{eq:b}\n\\end{align}");
        assert!(formula.packages().contains("amsmath"));
        formula.set_shape(Shape::Inline, "\n");
        assert_eq!(formula.write(), "$y=x$");
        assert_eq!(formula.packages().len(), 0);

        let mut rows = read("\\begin{align}\n  a &= b \\\\\n  c &= d\n\\end{align}");
        rows.set_shape(Shape::Display, "\n");
        assert_eq!(
            rows.write(),
            "\\[\n  \\begin{aligned}\n  a &= b \\\\\n  c &= d\n\\end{aligned}\n\\]"
        );
        rows.set_shape(Shape::Aligned, "\n");
        assert_eq!(rows.write(), "\\begin{align}\n  a &= b \\\\\n  c &= d\n\\end{align}");

        assert_eq!(read("$$ x $$").shape, Shape::Display);
        assert_eq!(read("\\begin{gather*}x\\end{gather*}").shape, Shape::Aligned);
    }

    #[test]
    fn samples_have_no_numbers() {
        assert_eq!(read("$x$").sample(), "$x$");
        let numbered = read("\\begin{equation}\\label{a}\n x\n\\end{equation}").sample();
        assert_eq!(numbered, "\\[x\\]");
        let aligned = read("\\begin{align}\n a&=b\\label{a}\n\\end{align}").sample();
        assert_eq!(aligned, "\\begin{align*}\n a&=b\n\\end{align*}");
        let blank = Formula::blank(Shape::Numbered, "\n");
        assert!(blank.is_unfilled() && blank.sample().contains("framebox"));
    }
}
