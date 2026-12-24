//! 表。セルの位置をソースの範囲で持ち、触った所だけを書き換える。
//!
//! 確かに読み取れる表だけを編集できるようにする。それ以外は理由を示して読み取り専用にする。

use std::ops::Range;

use crate::document::{Document, Edit, EditError, Preview};
use crate::index::{Index, Span, Syntax, is_tabular};
use crate::lexer::Kind;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Column {
    /// 列指定の中の範囲（`l` や `p{3cm}`。前後の罫線は含まない）。
    pub span: Span,
    pub text: String,
}

impl Column {
    pub fn align(&self) -> Option<Align> {
        match self.text.as_str() {
            "l" => Some(Align::Left),
            "c" => Some(Align::Center),
            "r" => Some(Align::Right),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cell {
    /// 前後の空白を除いた範囲。
    pub span: Span,
    pub text: String,
    /// `\multicolumn` で占める列の数。
    pub columns: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub cells: Vec<Cell>,
    /// 罫線などを除いた、最初のセルから最後のセルまで（前後の空白を含まない）。
    pub span: Span,
    /// `\\` と `\\[2mm]` の範囲。最後の行にはないことがある。
    pub end: Option<Span>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Table {
    /// 索引の中の環境の番号。
    pub environment: usize,
    pub name: String,
    pub span: Span,
    /// `\begin{…}` と引数を除いた中身。
    pub body: Span,
    pub columns: Vec<Column>,
    pub rows: Vec<Row>,
    /// 表全体を編集できない理由。
    pub locked: Option<&'static str>,
    /// 行や列の並びを変えられない理由。
    pub fixed_rows: Option<&'static str>,
    pub fixed_columns: Option<&'static str>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    Cell {
        row: usize,
        column: usize,
        text: String,
    },
    /// この番号の前に入れる。
    InsertRow(usize),
    DeleteRow(usize),
    /// 次の行と入れ替える。
    SwapRows(usize),
    InsertColumn(usize),
    DeleteColumn(usize),
    SwapColumns(usize),
    Align {
        column: usize,
        align: Align,
    },
}

const RULES: &[&str] = &[
    "\\hline",
    "\\toprule",
    "\\midrule",
    "\\bottomrule",
    "\\cline",
    "\\cmidrule",
    "\\specialrule",
    "\\addlinespace",
    "\\noalign",
];

/// 文書の中の表を、すべて読む。
pub fn tables(text: &str, index: &Index) -> Vec<Table> {
    (0..index.environments.len())
        .filter(|number| is_tabular(&index.environments[*number].name))
        .map(|number| read(text, index, number))
        .collect()
}

pub fn read(text: &str, index: &Index, number: usize) -> Table {
    let environment = &index.environments[number];
    let mut table = Table {
        environment: number,
        name: environment.name.clone(),
        span: environment.span.clone(),
        body: environment.body.clone(),
        columns: Vec::new(),
        rows: Vec::new(),
        locked: None,
        fixed_rows: None,
        fixed_columns: None,
    };
    if !matches!(environment.name.as_str(), "tabular" | "tabular*" | "tabularx" | "array") {
        table.locked = Some("この種類の表は、ソースで編集してください");
        return table;
    }
    if index.environments.iter().any(|other| other.parent == Some(number)) {
        table.locked = Some("表の中に別の環境があるため、ソースで編集してください");
        return table;
    }
    let Some(columns) = environment.arguments.iter().rfind(|argument| !argument.optional) else {
        table.locked = Some("列の指定を読み取れません");
        return table;
    };
    match read_columns(text, columns.span.clone()) {
        Some(found) if !found.is_empty() => table.columns = found,
        _ => {
            table.locked = Some("列の指定を読み取れません");
            return table;
        }
    }
    read_rows(text, index, &mut table, environment.body.clone());
    let width = table.columns.len();
    if table.locked.is_none()
        && table.rows.iter().any(|row| row.cells.iter().map(|c| c.columns).sum::<usize>() > width)
    {
        table.locked = Some("列指定より多いセルがあります");
    }
    table
}

/// 範囲の中の行を、セルの文字にする。読み取れなければ `None`。
pub(crate) fn cells(text: &str, index: &Index, body: Span) -> Option<Vec<Vec<String>>> {
    let mut table = Table {
        environment: 0,
        name: String::new(),
        span: body.clone(),
        body: body.clone(),
        columns: Vec::new(),
        rows: Vec::new(),
        locked: None,
        fixed_rows: None,
        fixed_columns: None,
    };
    read_rows(text, index, &mut table, body);
    let rows = table.rows.into_iter();
    let rows = rows.map(|row| row.cells.into_iter().map(|cell| cell.text).collect()).collect();
    table.locked.is_none().then_some(rows)
}

fn read_columns(text: &str, span: Span) -> Option<Vec<Column>> {
    let body = &text[span.clone()];
    let mut columns = Vec::new();
    let mut at = 0;
    while at < body.len() {
        let c = body[at..].chars().next()?;
        let start = at;
        at += c.len_utf8();
        let group = |from: usize| -> Option<usize> {
            let mut depth = 0;
            for (offset, c) in body[from..].char_indices() {
                match c {
                    '{' => depth += 1,
                    '}' => depth -= 1,
                    c if depth == 0 && !c.is_whitespace() => return None,
                    _ => {}
                }
                if depth == 0 && c == '}' {
                    return Some(from + offset + 1);
                }
            }
            None
        };
        match c {
            'l' | 'c' | 'r' | 'X' => {}
            'p' | 'm' | 'b' => at = group(at)?,
            '|' => continue,
            '@' | '!' | '>' | '<' => {
                at = group(at)?;
                continue;
            }
            c if c.is_whitespace() => continue,
            // `*{3}{c}` や独自の列は、1つずつの範囲に分けられない。
            _ => return None,
        }
        columns.push(Column {
            span: span.start + start..span.start + at,
            text: body[start..at].to_owned(),
        });
    }
    Some(columns)
}

fn read_rows(text: &str, index: &Index, table: &mut Table, body: Span) {
    let first = index.tokens.partition_point(|token| token.start < body.start);
    let mut at = first;
    // いま読んでいる行。`None` は、まだ罫線しか読んでいないとき。
    let mut start = body.start;
    let mut cells: Vec<Span> = Vec::new();
    let mut cell = body.start;
    let mut blank = true;
    while let Some(token) = index.tokens.get(at).copied().filter(|t| t.start < body.end) {
        let word = &text[token.span()];
        match token.kind {
            Kind::Comment => {
                // `%` の後ろにセルがあると、位置を取り違える。
                if !blank {
                    table.locked = Some("セルの間にコメントがあるため、ソースで編集してください");
                    return;
                }
                start = token.end;
                cell = token.end;
            }
            Kind::Command if blank && RULES.contains(&word) => {
                let limit = match word {
                    "\\cline" | "\\cmidrule" | "\\noalign" => 1,
                    "\\specialrule" => 3,
                    _ => 0,
                };
                if limit > 0 {
                    table.fixed_columns =
                        Some("途中までの罫線があるため、列の数と並びは変えられません");
                }
                let next =
                    if limit == 0 {
                        at + 1
                    } else {
                        // `\cmidrule(lr){1-2}` の丸括弧も読み飛ばす。
                        let mut next = at + 1;
                        if index.tokens.get(next).is_some_and(|t| {
                            t.kind == Kind::Text && text[t.span()].starts_with('(')
                        }) {
                            next += 1;
                        }
                        index.arguments(text, next - 1, limit).1
                    };
                start = index.tokens[next - 1].end;
                cell = start;
                at = next;
                continue;
            }
            Kind::Command => {
                blank = false;
                match word {
                    "\\multicolumn" => {
                        table.fixed_columns =
                            Some("結合したセルがあるため、列の数と並びは変えられません");
                    }
                    "\\multirow" => {
                        table.fixed_rows =
                            Some("結合したセルがあるため、行の数と並びは変えられません");
                    }
                    "\\tabularnewline" | "\\newline" | "\\verb" => {
                        table.locked = Some("この表は、ソースで編集してください");
                        return;
                    }
                    _ => {}
                }
            }
            Kind::Open => {
                blank = false;
                // 括弧の中の `&` は、列を区切らない。
                match index.mate(at) {
                    Some(close) => at = close,
                    None => {
                        table.locked = Some("「{」が閉じていません");
                        return;
                    }
                }
            }
            Kind::Ampersand => {
                blank = false;
                cells.push(cell..token.start);
                cell = token.end;
            }
            Kind::Symbol if word == "\\\\" => {
                let mut end = token.end;
                let mut next = at + 1;
                if index.tokens.get(next).is_some_and(|t| {
                    t.kind == Kind::Text && text[t.span()].starts_with('*') && t.end - t.start == 1
                }) {
                    end = index.tokens[next].end;
                    next += 1;
                }
                if index.tokens.get(next).is_some_and(|t| t.kind == Kind::BracketOpen) {
                    let close = index.tokens[next..]
                        .iter()
                        .position(|token| token.kind == Kind::BracketClose);
                    if let Some(close) = close {
                        next += close + 1;
                        end = index.tokens[next - 1].end;
                    }
                }
                cells.push(cell..token.start);
                push_row(text, table, start, &mut cells, Some(token.start..end));
                start = end;
                cell = end;
                blank = true;
                at = next;
                continue;
            }
            Kind::Space | Kind::Paragraph => {}
            _ => blank = false,
        }
        at += 1;
    }
    if !blank {
        cells.push(cell..body.end);
        push_row(text, table, start, &mut cells, None);
    }
}

fn trimmed(text: &str, span: Span) -> Span {
    let body = &text[span.clone()];
    // 空のセルは、`&` のすぐ後ろの空白を1つ残した所とする。
    if body.trim().is_empty() && body.starts_with(' ') {
        return span.start + 1..span.start + 1;
    }
    let start = span.start + body.len() - body.trim_start().len();
    let end = start + body.trim().len();
    start..end
}

fn push_row(text: &str, table: &mut Table, _: usize, cells: &mut Vec<Span>, end: Option<Span>) {
    let cells: Vec<Cell> = std::mem::take(cells)
        .into_iter()
        .map(|span| {
            let span = trimmed(text, span);
            let body = text[span.clone()].to_owned();
            let columns = body
                .strip_prefix("\\multicolumn{")
                .and_then(|rest| rest.split('}').next()?.trim().parse().ok())
                .unwrap_or(1);
            Cell { span, text: body, columns }
        })
        .collect();
    let span = cells[0].span.start..cells[cells.len() - 1].span.end;
    table.rows.push(Row { cells, span, end });
}

impl Table {
    pub fn is_editable(&self) -> bool {
        self.locked.is_none()
    }

    /// 編集後に、こうなっているはずの中身。足りないセルは空として数える。
    fn grid(&self) -> Vec<Vec<String>> {
        self.rows
            .iter()
            .map(|row| {
                let mut cells: Vec<String> = row.cells.iter().map(|c| c.text.clone()).collect();
                let used: usize = row.cells.iter().map(|cell| cell.columns).sum();
                cells.resize(cells.len() + self.columns.len().saturating_sub(used), String::new());
                cells
            })
            .collect()
    }

    /// 変更をソースの編集に直す。
    pub fn edits(
        &self,
        text: &str,
        newline: &str,
        change: &Change,
    ) -> Result<Vec<Edit>, &'static str> {
        if let Some(reason) = self.locked {
            return Err(reason);
        }
        const GONE: &str = "変更する場所がありません";
        let rows = |row: usize| self.rows.get(row).ok_or(GONE);
        match change {
            Change::Cell { row, column, text: new } => {
                let row = rows(*row)?;
                check_cell(new)?;
                match row.cells.get(*column) {
                    Some(cell) => {
                        Ok(vec![Edit::new(cell.span.clone(), pad(text, &cell.span, new))])
                    }
                    // 省かれていたセルを補う。
                    None if *column < self.columns.len() => {
                        let gap = " &".repeat(*column + 1 - row.cells.len());
                        Ok(vec![Edit::insert(row.span.end, format!("{gap} {new}"))])
                    }
                    None => Err(GONE),
                }
            }
            Change::Align { column, align } => {
                let column = self.columns.get(*column).ok_or(GONE)?;
                if column.align().is_none() {
                    return Err("幅を決めた列の配置は、ソースで変えてください");
                }
                let letter = match align {
                    Align::Left => "l",
                    Align::Center => "c",
                    Align::Right => "r",
                };
                Ok(vec![Edit::new(column.span.clone(), letter)])
            }
            Change::InsertRow(at) => {
                self.fixed_rows.map_or(Ok(()), Err)?;
                self.insert_row(text, newline, *at)
            }
            Change::DeleteRow(at) => {
                self.fixed_rows.map_or(Ok(()), Err)?;
                self.delete_row(text, *at)
            }
            Change::SwapRows(at) => {
                self.fixed_rows.map_or(Ok(()), Err)?;
                let (a, b) = (rows(*at)?, rows(*at + 1)?);
                Ok(swap(text, &a.span, &b.span))
            }
            Change::InsertColumn(at) => {
                self.fixed_columns.map_or(Ok(()), Err)?;
                if *at > self.columns.len() {
                    return Err(GONE);
                }
                let (place, letter) = match self.columns.get(*at) {
                    Some(column) => (column.span.start, column),
                    None => (self.columns[at - 1].span.end, &self.columns[at - 1]),
                };
                // 罫線のある表では、列の間にも罫線を足す。
                let spec = letter.align().map_or("l", |_| letter.text.as_str());
                let around =
                    &text[self.columns[0].span.start..self.columns.last().ok_or(GONE)?.span.end];
                let ruled =
                    self.columns.len() > 1 && around.matches('|').count() >= self.columns.len() - 1;
                let spec = match (ruled, *at == self.columns.len()) {
                    (false, _) => spec.to_owned(),
                    (true, true) => format!("|{spec}"),
                    (true, false) => format!("{spec}|"),
                };
                let mut edits = vec![Edit::insert(place, spec)];
                for row in &self.rows {
                    if let Some(cell) = row.cells.get(*at) {
                        edits.push(Edit::insert(cell.span.start, "& "));
                    } else if row.cells.len() == *at {
                        edits.push(Edit::insert(row.span.end, " &"));
                    }
                }
                Ok(edits)
            }
            Change::DeleteColumn(at) => {
                self.fixed_columns.map_or(Ok(()), Err)?;
                if self.columns.len() < 2 {
                    return Err("最後の1列は消せません");
                }
                let column = self.columns.get(*at).ok_or(GONE)?;
                // 続く罫線を1本、一緒に消す。最後の列では前の罫線を消す。
                let mut span = column.span.clone();
                if let Some(next) = self.columns.get(at + 1) {
                    if text[span.end..next.span.start].starts_with('|') {
                        span.end += 1;
                    }
                } else if text[self.columns[at - 1].span.end..span.start].ends_with('|') {
                    span.start -= 1;
                }
                let mut edits = vec![Edit::new(span, "")];
                for row in &self.rows {
                    let Some(cell) = row.cells.get(*at) else { continue };
                    let span = match (row.cells.get(at + 1), *at) {
                        (Some(next), _) => cell.span.start..next.span.start,
                        (None, 0) => cell.span.clone(),
                        (None, _) => row.cells[at - 1].span.end..cell.span.end,
                    };
                    edits.push(Edit::new(span, ""));
                }
                Ok(edits)
            }
            Change::SwapColumns(at) => {
                self.fixed_columns.map_or(Ok(()), Err)?;
                let (Some(a), Some(b)) = (self.columns.get(*at), self.columns.get(at + 1)) else {
                    return Err(GONE);
                };
                let mut edits = swap(text, &a.span, &b.span);
                for row in &self.rows {
                    match (row.cells.get(*at), row.cells.get(at + 1)) {
                        (Some(a), Some(b)) => {
                            let gap = &text[a.span.end..b.span.start];
                            let whole = a.span.start..b.span.end;
                            // 空のセルでも `&` との間を空けて並べる。
                            let new = format!("{}{gap}{}", b.text, a.text);
                            edits.push(Edit::new(whole, new));
                        }
                        (Some(a), None) => {
                            edits.push(Edit::new(a.span.clone(), format!("& {}", a.text)));
                        }
                        _ => {}
                    }
                }
                Ok(edits)
            }
        }
    }

    fn insert_row(&self, text: &str, newline: &str, at: usize) -> Result<Vec<Edit>, &'static str> {
        if at > self.rows.len() || self.rows.is_empty() {
            return Err("変更する場所がありません");
        }
        let empty = vec![""; self.columns.len()].join(" & ");
        let near = &self.rows[at.min(self.rows.len() - 1)];
        let line = text[..near.span.start].rfind('\n').map_or(0, |found| found + 1);
        let before = &text[line..near.span.start];
        let indent = &before[..before.len() - before.trim_start().len()];
        // すべての行の間に横線があれば、同じように線を引く。
        let gaps: Vec<&str> = self
            .rows
            .windows(2)
            .filter_map(|pair| Some(&text[pair[0].end.as_ref()?.end..pair[1].span.start]))
            .collect();
        let ruled = !gaps.is_empty() && gaps.iter().all(|gap| gap.trim() == "\\hline");
        let rule = if ruled { format!("{indent}\\hline{newline}") } else { String::new() };
        if at < self.rows.len() {
            let row = &self.rows[at];
            let new = format!("{empty} \\\\{newline}{rule}{indent}");
            return Ok(vec![Edit::insert(row.span.start, new.trim_start().to_owned())]);
        }
        let last = &self.rows[at - 1];
        Ok(match &last.end {
            Some(end) => {
                vec![Edit::insert(
                    end.end,
                    format!("{newline}{rule}{indent}{} \\\\", empty.trim_start()),
                )]
            }
            None => vec![Edit::insert(
                last.span.end,
                format!(" \\\\{newline}{rule}{indent}{}", empty.trim_start()),
            )],
        })
    }

    fn delete_row(&self, text: &str, at: usize) -> Result<Vec<Edit>, &'static str> {
        if self.rows.len() < 2 {
            return Err("最後の1行は消せません");
        }
        let row = self.rows.get(at).ok_or("変更する場所がありません")?;
        let Some(end) = &row.end else {
            // `\\` のない最後の行。前の行の `\\` は残してよい。
            return Ok(vec![Edit::new(row.span.clone(), "")]);
        };
        let previous =
            at.checked_sub(1).and_then(|at| self.rows[at].end.as_ref()).map(|end| end.end);
        let next = self.rows.get(at + 1).map(|next| next.span.start);
        let after = match next {
            Some(next) => &text[end.end..next],
            None => "",
        };
        let before = previous.map(|previous| &text[previous..row.span.start]);
        let lead = &text[previous.unwrap_or(self.body.start)..row.span.start];
        // 前後の線が同じなら、片方を行と一緒に消す。
        if let Some(next) = next
            && (after.trim().is_empty() || lead.trim() == after.trim())
        {
            return Ok(vec![Edit::new(row.span.start..next, "")]);
        }
        if let (Some(previous), Some(before)) = (previous, before)
            && before.trim().is_empty()
        {
            return Ok(vec![Edit::new(previous..end.end, "")]);
        }
        if next.is_none()
            && let (Some(previous), Some(before)) = (previous, before)
        {
            let environment = &text[end.end..self.span.end];
            if environment.trim_start().starts_with(before.trim()) {
                return Ok(vec![Edit::new(previous..end.end, "")]);
            }
        }
        Ok(vec![Edit::new(row.span.start..end.end, "")])
    }

    /// 変更の結果を作り、セルの欠落や重複がないことを確かめる。
    pub fn preview(
        &self,
        document: &Document,
        syntax: &Syntax,
        change: &Change,
    ) -> Result<(Vec<Edit>, Preview), String> {
        let edits = self.edits(document.text(), document.newline(), change)?;
        let preview = document
            .preview(&edits, self.span.clone())
            .map_err(|error: EditError| error.to_string())?;
        let after =
            Document::new(preview.text.clone(), document.encoding(), document.verbatim().clone());
        let index = Index::build(&after, syntax);
        let result = index
            .environments
            .iter()
            .position(|environment| environment.span.start == self.span.start)
            .map(|number| read(&preview.text, &index, number))
            .ok_or("表の範囲が変わるため、変更しませんでした")?;
        if result.grid() != self.expected(change) || result.locked.is_some() {
            return Err("セルの内容を保てないため、変更しませんでした".into());
        }
        Ok((edits, preview))
    }

    fn expected(&self, change: &Change) -> Vec<Vec<String>> {
        let mut grid = self.grid();
        match change {
            Change::Cell { row, column, text } => grid[*row][*column] = text.trim().to_owned(),
            Change::InsertRow(at) => grid.insert(*at, vec![String::new(); self.columns.len()]),
            Change::DeleteRow(at) => {
                grid.remove(*at);
            }
            Change::SwapRows(at) => grid.swap(*at, at + 1),
            Change::InsertColumn(at) => {
                grid.iter_mut().for_each(|row| row.insert(*at, String::new()));
            }
            Change::DeleteColumn(at) => grid.iter_mut().for_each(|row| {
                row.remove(*at);
            }),
            Change::SwapColumns(at) => grid.iter_mut().for_each(|row| row.swap(*at, at + 1)),
            Change::Align { .. } => {}
        }
        grid
    }
}

/// 空のセルに入れるとき、`&` とくっつかないようにする。
fn pad(text: &str, span: &Span, new: &str) -> String {
    let new = new.trim();
    if !span.is_empty() || new.is_empty() {
        return new.to_owned();
    }
    let before = text[..span.start].ends_with('&');
    let after = text[span.end..].starts_with(['&', '\\']);
    format!("{}{new}{}", if before { " " } else { "" }, if after { " " } else { "" })
}

/// セルの中に、表の形を変えるものが入っていないか。
fn check_cell(text: &str) -> Result<(), &'static str> {
    let document = Document::from_text(text);
    let index = Index::build(&document, &Syntax::default());
    if !index.problems.is_empty() {
        return Err("括弧か数式が閉じていません");
    }
    let mut depth = 0;
    for token in &index.tokens {
        match token.kind {
            Kind::Open => depth += 1,
            Kind::Close => depth -= 1,
            Kind::Ampersand if depth == 0 => return Err("「&」は「\\&」と書きます"),
            Kind::Comment => return Err("「%」は「\\%」と書きます"),
            Kind::Symbol if depth == 0 && &text[token.span()] == "\\\\" => {
                return Err("セルの中では改行できません");
            }
            _ => {}
        }
    }
    if text.contains('\n') { Err("セルの中では改行できません") } else { Ok(()) }
}

fn swap(text: &str, a: &Range<usize>, b: &Range<usize>) -> Vec<Edit> {
    vec![Edit::new(a.clone(), &text[b.clone()]), Edit::new(b.clone(), &text[a.clone()])]
}

// ---- 見た目 ----

/// 画面で描くための、表の見た目。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Look {
    /// 列の左にある縦線の数。最後は、右端の線。
    pub bars: Vec<usize>,
    /// 行の上にある横線。最後は、下端の線。
    pub rules: Vec<Rule>,
    pub rows: Vec<Vec<LookCell>>,
}

/// 横線を引く列。全体なら `0..列の数`。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Rule(pub Vec<Range<usize>>);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LookCell {
    pub text: String,
    pub align: Align,
    pub columns: usize,
}

/// `\multicolumn` や `\multirow` の、最後の引数の中身と、列の指定。
fn merged(text: &str) -> Option<(String, Option<String>)> {
    let command = ["\\multicolumn", "\\multirow"].into_iter().find(|c| text.starts_with(c))?;
    let index = Index::build(&Document::from_text(text), &Syntax::default());
    let (arguments, _) = index.arguments(text, 0, 3);
    let required: Vec<_> = arguments.iter().filter(|a| !a.optional).collect();
    let [_, second, last] = required[..] else { return None };
    let spec = (command == "\\multicolumn").then(|| text[second.span.clone()].to_owned());
    Some((text[last.span.clone()].to_owned(), spec))
}

/// 結合の書き方を外した、セルの中身。
fn plain(text: &str) -> (String, Option<Align>) {
    let (mut text, mut align) = (text.to_owned(), None);
    while let Some((inner, spec)) = merged(text.trim()) {
        if let Some(spec) = spec {
            align = spec.chars().find_map(|c| match c {
                'l' => Some(Align::Left),
                'c' => Some(Align::Center),
                'r' => Some(Align::Right),
                _ => None,
            });
        }
        text = inner;
    }
    (text.trim().to_owned(), align)
}

impl Table {
    pub fn look(&self, text: &str, spec: &Span) -> Look {
        let width = self.columns.len();
        let count = |span: Span| {
            // `>{…|…}` の中の縦線は数えない。
            let mut depth = 0;
            let mut bars = 0;
            for c in text.get(span).unwrap_or("").chars() {
                match c {
                    '{' => depth += 1,
                    '}' => depth -= 1,
                    '|' if depth == 0 => bars += 1,
                    _ => {}
                }
            }
            bars
        };
        let mut from = spec.start;
        let mut bars = Vec::new();
        for column in &self.columns {
            bars.push(count(from..column.span.start));
            from = column.span.end;
        }
        bars.push(count(from..spec.end));
        let mut rules = Vec::new();
        let mut from = self.body.start;
        for row in &self.rows {
            rules.push(rule(text.get(from..row.span.start).unwrap_or(""), width));
            from = row.end.as_ref().map_or(row.span.end, |end| end.end);
        }
        rules.push(rule(text.get(from..self.body.end).unwrap_or(""), width));
        let rows = self
            .rows
            .iter()
            .map(|row| {
                let mut at = 0;
                let mut cells: Vec<LookCell> = Vec::new();
                for cell in &row.cells {
                    let own = self.columns.get(at).and_then(Column::align);
                    let (text, align) = plain(&cell.text);
                    let align = align.or(own).unwrap_or(Align::Left);
                    cells.push(LookCell { text, align, columns: cell.columns });
                    at += cell.columns;
                }
                for _ in at..width {
                    cells.push(LookCell { text: String::new(), align: Align::Left, columns: 1 });
                }
                cells
            })
            .collect();
        Look { bars, rules, rows }
    }
}

/// 行の間に書かれた横線。
fn rule(between: &str, width: usize) -> Rule {
    let mut found = Vec::new();
    for (at, _) in between.match_indices('\\') {
        let rest = &between[at..];
        let is = |name: &str| {
            rest.strip_prefix(name)
                .is_some_and(|rest| !rest.starts_with(|c: char| c.is_ascii_alphabetic()))
        };
        if ["\\hline", "\\toprule", "\\midrule", "\\bottomrule"].into_iter().any(is) {
            found.push(0..width);
        } else if is("\\cline") || is("\\cmidrule") {
            let range = rest.split_once('{').and_then(|(_, rest)| rest.split_once('}'));
            let range = range.and_then(|(range, _)| range.split_once('-'));
            if let Some((Ok(a), Ok(b))) =
                range.map(|(a, b)| (a.trim().parse::<usize>(), b.trim().parse::<usize>()))
                && 0 < a
                && a <= b
            {
                found.push(a - 1..b.min(width));
            }
        }
    }
    Rule(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOOKTABS: &str = "\\begin{tabular}{llr}\\toprule\n  名称 & 会社 & 数\\\\\\midrule\n  a & b & 1\\\\\n  c &  & 2\\\\\\bottomrule\n\\end{tabular}";
    const RULED: &str = "\\begin{tabular}{|c|c|}\r\n\\hline\r\n\tA & B \\\\\r\n\\hline\r\n\tC & D \\\\\r\n\\hline\r\n\\end{tabular}";

    fn first(text: &str) -> (Document, Table) {
        let document = Document::from_text(text);
        let index = Index::build(&document, &Syntax::default());
        let table = tables(text, &index).remove(0);
        (document, table)
    }

    fn change(text: &str, change: Change) -> String {
        let (document, table) = first(text);
        table.preview(&document, &Syntax::default(), &change).unwrap().1.text
    }

    #[test]
    fn reads_cells_and_rules() {
        let (_, table) = first(BOOKTABS);
        assert_eq!(table.locked, None);
        assert_eq!(table.columns.len(), 3);
        assert_eq!(table.grid(), [["名称", "会社", "数"], ["a", "b", "1"], ["c", "", "2"]]);
        let (_, table) = first(RULED);
        assert_eq!(table.grid(), [["A", "B"], ["C", "D"]]);
    }

    #[test]
    fn cell_edit_touches_only_the_cell() {
        assert_eq!(
            change(BOOKTABS, Change::Cell { row: 1, column: 1, text: "新\\&".into() }),
            BOOKTABS.replace("a & b", "a & 新\\&")
        );
        let filled = change(BOOKTABS, Change::Cell { row: 2, column: 1, text: "x".into() });
        assert!(filled.contains("c & x & 2"), "{filled}");
    }

    #[test]
    fn rows_change_with_their_rules() {
        assert_eq!(
            change(RULED, Change::DeleteRow(1)),
            RULED.replace("\tC & D \\\\\r\n\\hline\r\n", "")
        );
        assert_eq!(
            change(RULED, Change::DeleteRow(0)),
            RULED.replace("\tA & B \\\\\r\n\\hline\r\n", "")
        );
        let inserted = change(RULED, Change::InsertRow(2));
        assert_eq!(inserted.matches("\\hline").count(), 4);
        assert_eq!(inserted.matches("\r\n").count(), inserted.matches('\n').count());
        let deleted = change(BOOKTABS, Change::DeleteRow(1));
        for rule in ["\\toprule", "\\midrule", "\\bottomrule"] {
            assert!(deleted.contains(rule), "{deleted}");
        }
        assert!(
            change(BOOKTABS, Change::SwapRows(1))
                .contains("\\midrule\n  c &  & 2\\\\\n  a & b & 1\\\\\\bottomrule")
        );
    }

    #[test]
    fn every_structural_change_keeps_the_other_cells() {
        // `preview` が、期待する中身と比べている。
        for text in [BOOKTABS, RULED, "\\begin{array}{cc} a & b \\\\ c & d \\end{array}"] {
            let (_, table) = first(text);
            let (rows, columns) = (table.rows.len(), table.columns.len());
            for at in 0..=rows {
                change(text, Change::InsertRow(at));
            }
            for at in 0..rows {
                change(text, Change::DeleteRow(at));
            }
            for at in 0..rows - 1 {
                change(text, Change::SwapRows(at));
            }
            for at in 0..=columns {
                change(text, Change::InsertColumn(at));
            }
            for at in 0..columns {
                change(text, Change::DeleteColumn(at));
                change(text, Change::Align { column: at, align: Align::Right });
            }
            for at in 0..columns - 1 {
                change(text, Change::SwapColumns(at));
            }
        }
    }

    #[test]
    fn columns_keep_their_borders() {
        assert!(change(RULED, Change::InsertColumn(1)).starts_with("\\begin{tabular}{|c|c|c|}"));
        assert!(change(RULED, Change::DeleteColumn(1)).starts_with("\\begin{tabular}{|c|}"));
        assert!(change(RULED, Change::InsertColumn(2)).starts_with("\\begin{tabular}{|c|c|c|}"));
    }

    #[test]
    fn short_rows_are_allowed() {
        let text = "\\begin{tabular}{|c|c|c|}\n\\hline\na & b \\\\\n\\hline\n\\end{tabular}";
        let result = change(text, Change::Cell { row: 0, column: 2, text: "c".into() });
        assert!(result.contains("a & b & c \\\\"), "{result}");
    }

    #[test]
    fn uncertain_tables_are_read_only() {
        for text in [
            "\\begin{longtable}{l}a\\\\\\end{longtable}",
            "\\begin{tabular}{*{3}{c}}a&b&c\\end{tabular}",
            "\\begin{tabular}{l}\\begin{itemize}\\end{itemize}\\end{tabular}",
            "\\begin{tabular}{l}a & b\\end{tabular}",
            "\\begin{tabular}{ll}a % x\n & b\\end{tabular}",
        ] {
            let (document, table) = first(text);
            assert!(!table.is_editable(), "{text}");
            let result = table.preview(&document, &Syntax::default(), &Change::InsertRow(0));
            assert!(result.is_err());
        }
    }

    #[test]
    fn merged_cells_limit_what_can_change() {
        let text =
            "\\begin{tabular}{lll}\\multicolumn{2}{c}{a & b} & c\\\\ d & e & f\\\\\\end{tabular}";
        let (document, table) = first(text);
        assert_eq!(table.rows[0].cells.len(), 2);
        let syntax = Syntax::default();
        assert!(table.preview(&document, &syntax, &Change::DeleteColumn(0)).is_err());
        assert!(table.preview(&document, &syntax, &Change::DeleteRow(1)).is_ok());
        let edit = Change::Cell { row: 1, column: 0, text: "x".into() };
        assert!(table.preview(&document, &syntax, &edit).is_ok());
    }

    #[test]
    fn dangerous_cell_text_is_refused() {
        let (document, table) = first(BOOKTABS);
        for text in ["a & b", "50%", "a \\\\ b", "{", "$x", "a\nb"] {
            let change = Change::Cell { row: 1, column: 0, text: text.into() };
            assert!(table.preview(&document, &Syntax::default(), &change).is_err(), "{text}");
        }
        let change = Change::Cell { row: 1, column: 0, text: "\\SI{5}{\\%}".into() };
        assert!(table.preview(&document, &Syntax::default(), &change).is_ok());
    }

    #[test]
    fn the_look_has_rules_and_merged_cells() {
        let text = "\\begin{tabular}{|l|c||r|}\\hline\na & \\multicolumn{2}{r|}{b}\\\\\n\\cline{2-3}\nc & \\multirow{2}{*}{$x$}\\\\\\hline\\hline\n\\end{tabular}";
        let index = Index::build(&Document::from_text(text), &Syntax::default());
        let table = read(text, &index, 0);
        let spec = index.environments[0].arguments.last().unwrap().span.clone();
        let look = table.look(text, &spec);
        assert_eq!(look.bars, [1, 1, 2, 1]);
        assert_eq!(look.rules[0].0.as_slice(), std::slice::from_ref(&(0..3)));
        assert_eq!(look.rules[1].0.as_slice(), std::slice::from_ref(&(1..3)));
        assert_eq!(look.rules[2].0, [0..3, 0..3]);
        assert_eq!(look.rows[0][1].text, "b");
        assert_eq!((look.rows[0][1].align, look.rows[0][1].columns), (Align::Right, 2));
        assert_eq!(look.rows[1][1].text, "$x$");
        assert_eq!(look.rows[1].len(), 3);
    }
}
