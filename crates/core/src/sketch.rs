//! 枠の式の編集。カーソルの移動と、部品を入れる・包む・消す操作。

use crate::formula::{Kind, Node, Slot, parse, template, write};
use crate::symbols::SYMBOLS;

/// 枠までの道。部品の番号と、その中の枠の番号を外側から並べる。
pub type Path = Vec<(usize, usize)>;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Cursor {
    pub path: Path,
    /// 枠の中の、この番号の部品の前。
    pub at: usize,
    /// 選び始めた所。
    pub mark: Option<usize>,
}

/// 文字を打った結果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Typed {
    Done,
    /// `\` が打たれた。記号を名前で探す。
    Search,
    Ignored,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sketch {
    pub body: Vec<Node>,
    pub cursor: Cursor,
}

/// 左から数えた、文書の中での順。
fn order(path: &[(usize, usize)], at: Option<usize>) -> Vec<usize> {
    path.iter().flat_map(|(node, slot)| [*node, *slot]).chain(at).collect()
}

impl Sketch {
    /// カーソルは、最初の空の枠か、式の終わりに置く。
    pub fn new(body: Vec<Node>) -> Self {
        let mut sketch = Self { body, cursor: Cursor::default() };
        sketch.cursor.path = sketch.outermost();
        sketch.cursor.at = sketch.row().len();
        sketch.settle();
        sketch.to_empty();
        sketch
    }

    /// 式の一番外側の枠。複数行なら、最後のセル。
    fn outermost(&self) -> Path {
        match self.body.iter().position(|node| node.kind == Kind::Grid && node.head.is_empty()) {
            Some(at) => vec![(at, self.body[at].slots.len().saturating_sub(1))],
            None => Vec::new(),
        }
    }

    pub fn slot(&self, path: &[(usize, usize)]) -> Option<&Slot> {
        let (last, before) = path.split_last()?;
        self.at(before)?.get(last.0)?.slots.get(last.1)
    }

    fn at(&self, path: &[(usize, usize)]) -> Option<&Vec<Node>> {
        let mut row = &self.body;
        for (node, slot) in path {
            row = &row.get(*node)?.slots.get(*slot)?.row;
        }
        Some(row)
    }

    pub fn row(&self) -> &Vec<Node> {
        self.at(&self.cursor.path).unwrap_or(&self.body)
    }

    fn row_mut(&mut self) -> &mut Vec<Node> {
        let mut row = &mut self.body;
        for (node, slot) in &self.cursor.path {
            row = &mut row[*node].slots[*slot].row;
        }
        row
    }

    /// カーソルのある枠を持つ部品。
    fn parent(&self) -> Option<&Node> {
        let (last, before) = self.cursor.path.split_last()?;
        self.at(before)?.get(last.0)
    }

    fn is_text(&self) -> bool {
        self.parent().is_some_and(|parent| parent.kind == Kind::Text)
    }

    /// 終わりの空白とラベルの前に下がる。
    fn settle(&mut self) {
        let row = self.row();
        let mut at = self.cursor.at.min(row.len());
        while at > 0 && !row[at - 1].is_visible() {
            at -= 1;
        }
        // 前に何もなければ、始まりの空白の後ろに置く。
        if at == 0 {
            at = row.iter().take_while(|node| !node.is_visible()).count();
            if at == row.len() {
                // 空白だけの枠。行の始まりでは字下げの後ろ、ほかでは改行の前に置く。
                let starts = self.parent().is_none_or(|grid| {
                    let slot = self.cursor.path.last().map_or(0, |(_, slot)| *slot);
                    grid.lines().iter().any(|line| line.start == slot)
                });
                at = usize::from(starts || row.len() > 1).min(row.len());
            }
        }
        self.cursor.at = at;
    }

    pub fn selection(&self) -> Option<std::ops::Range<usize>> {
        let (mark, at) = (self.cursor.mark?, self.cursor.at);
        (mark != at).then(|| mark.min(at)..mark.max(at))
    }

    /// すべての枠を、前から順に。
    pub fn slots(&self) -> Vec<Path> {
        fn walk(row: &[Node], path: &mut Path, found: &mut Vec<Path>) {
            for (number, node) in row.iter().enumerate() {
                for (slot, inner) in node.slots.iter().enumerate() {
                    path.push((number, slot));
                    found.push(path.clone());
                    walk(&inner.row, path, found);
                    path.pop();
                }
            }
        }
        let mut found = Vec::new();
        walk(&self.body, &mut Vec::new(), &mut found);
        found
    }

    fn is_empty_slot(&self, path: &[(usize, usize)]) -> bool {
        self.slot(path).is_some_and(|slot| slot.required && slot.is_blank())
    }

    /// カーソルを枠の終わりに置く。
    pub fn enter(&mut self, path: Path) {
        self.cursor = Cursor { at: self.at(&path).map_or(0, Vec::len), path, mark: None };
        self.settle();
    }

    /// 部品を押した。`after` なら、その後ろに置く。
    pub fn place(&mut self, path: Path, at: usize) {
        self.cursor = Cursor { path, at, mark: None };
        self.settle();
    }

    /// 残っている空の枠へ移る。
    pub fn to_empty(&mut self) -> bool {
        let here = order(&self.cursor.path, Some(self.cursor.at));
        let mut empty: Vec<Path> =
            self.slots().into_iter().filter(|path| self.is_empty_slot(path)).collect();
        // カーソルのある枠から後ろを先に見る。
        if self.is_empty_slot(&self.cursor.path) {
            return true;
        }
        let next = empty.iter().position(|path| order(path, None) > here).unwrap_or(0);
        if empty.is_empty() {
            return false;
        }
        self.enter(empty.swap_remove(next));
        true
    }

    /// Tab。次の枠へ移る。もうなければ、部品の外へ出る。端なら偽。
    pub fn next(&mut self, forward: bool) -> bool {
        let here = order(&self.cursor.path, Some(self.cursor.at));
        let own = self.cursor.path.clone();
        let mut slots = self.slots();
        let root = Vec::new();
        if forward {
            let next = slots.into_iter().find(|path| order(path, None) > here);
            if let Some(next) = next {
                self.enter(next);
                return true;
            }
            let last = self.outermost();
            let end = self.at(&last).map_or(0, |row| row.len());
            let mut out = self.clone();
            out.place(last, end);
            let moved = out.cursor != Cursor { mark: None, ..self.cursor.clone() };
            self.cursor = out.cursor;
            return moved;
        }
        slots.insert(0, root);
        // 一番外側の複数行の外には、出ない。
        let bare = !self.outermost().is_empty();
        let before = slots
            .into_iter()
            .rfind(|path| *path != own && order(path, None) < here && !(bare && path.is_empty()));
        match before {
            Some(path) => {
                self.enter(path);
                true
            }
            None => false,
        }
    }

    pub fn step(&mut self, forward: bool, select: bool) {
        if !select && self.selection().is_none() {
            self.cursor.mark = None;
        }
        let row = self.row();
        let at = self.cursor.at;
        if select {
            let mark = self.cursor.mark.unwrap_or(at);
            let to = if forward {
                (at..row.len()).find(|n| row[*n].is_visible()).map(|n| n + 1)
            } else {
                (0..at).rev().find(|n| row[*n].is_visible())
            };
            self.cursor.at = to.unwrap_or(at);
            self.cursor.mark = Some(mark);
            return;
        }
        if let Some(range) = self.selection() {
            self.cursor.at = if forward { range.end } else { range.start };
            self.cursor.mark = None;
            return;
        }
        let near = if forward {
            (at..row.len()).find(|n| row[*n].is_visible())
        } else {
            (0..at).rev().find(|n| row[*n].is_visible())
        };
        if let Some(near) = near {
            let count = row[near].slots.len();
            if count == 0 {
                self.cursor.at = if forward { near + 1 } else { near };
            } else {
                self.cursor.path.push((near, if forward { 0 } else { count - 1 }));
                self.cursor.at = if forward { 0 } else { self.row().len() };
                self.settle();
            }
            return;
        }
        // 枠の端。隣の枠か、部品の外へ出る。
        let Some((node, slot)) = self.cursor.path.pop() else { return };
        let count = self.row()[node].slots.len();
        let beside = if forward { slot + 1 } else { slot.wrapping_sub(1) };
        if beside < count {
            self.cursor.path.push((node, beside));
            self.cursor.at = if forward { 0 } else { self.row().len() };
            self.settle();
        } else if self.row()[node].kind == Kind::Grid && self.row()[node].head.is_empty() {
            self.cursor.path.push((node, slot));
        } else {
            self.cursor.at = node + usize::from(forward);
        }
    }

    /// 上下の枠へ移る。
    pub fn vertical(&mut self, down: bool) -> bool {
        for depth in (0..self.cursor.path.len()).rev() {
            let (node, slot) = self.cursor.path[depth];
            let Some(parent) = self.at(&self.cursor.path[..depth]).and_then(|row| row.get(node))
            else {
                continue;
            };
            let to = match parent.kind {
                Kind::Fraction | Kind::Binomial | Kind::Over if down => (slot == 0).then_some(1),
                Kind::Fraction | Kind::Binomial | Kind::Over => (slot == 1).then_some(0),
                Kind::Under if down => (slot == 1).then_some(0),
                Kind::Under => (slot == 0).then_some(1),
                Kind::Grid => {
                    let lines = parent.lines();
                    let line = lines.iter().position(|line| line.contains(&slot)).unwrap_or(0);
                    let column = slot - lines[line].start;
                    let next = if down { line + 1 } else { line.wrapping_sub(1) };
                    lines.get(next).map(|line| (line.start + column).min(line.end - 1))
                }
                _ => None,
            };
            if let Some(to) = to {
                let mut path = self.cursor.path[..depth].to_vec();
                path.push((node, to));
                self.enter(path);
                return true;
            }
        }
        // 上付きと下付きは、隣の部品にある。
        let row = self.row();
        let wanted = if down { Kind::Lower } else { Kind::Upper };
        let near = [self.cursor.at.checked_sub(1), Some(self.cursor.at)];
        let near =
            near.into_iter().flatten().find(|n| row.get(*n).is_some_and(|x| x.kind == wanted));
        if let Some(near) = near {
            let mut path = self.cursor.path.clone();
            path.push((near, 0));
            self.enter(path);
            return true;
        }
        false
    }

    pub fn edge(&mut self, end: bool) {
        self.cursor.mark = None;
        self.cursor.at = if end { self.row().len() } else { 0 };
        self.settle();
    }

    pub fn select_all(&mut self) {
        self.edge(false);
        self.cursor.mark = Some(self.cursor.at);
        self.cursor.at = self.row().len();
        while self.cursor.at > 0 && !self.row()[self.cursor.at - 1].is_visible() {
            self.cursor.at -= 1;
        }
    }

    fn cut(&mut self) -> Vec<Node> {
        let Some(range) = self.selection() else {
            self.cursor.mark = None;
            return Vec::new();
        };
        self.cursor.at = range.start;
        self.cursor.mark = None;
        self.row_mut().drain(range).collect()
    }

    pub fn selected(&self) -> Option<String> {
        Some(write(&self.row()[self.selection()?]))
    }

    /// 部品を入れる。選んだものがあれば、最初の枠に包む。
    pub fn insert(&mut self, mut new: Vec<Node>) {
        fn first(row: &mut [Node]) -> Option<&mut Slot> {
            for node in row {
                for slot in &mut node.slots {
                    if slot.required && slot.is_blank() {
                        return Some(slot);
                    }
                    if let Some(found) = first(&mut slot.row) {
                        return Some(found);
                    }
                }
            }
            None
        }
        // 上付きと下付きは、選んだものの後ろに付ける。
        let script =
            matches!(new.as_slice(), [only] if matches!(only.kind, Kind::Upper | Kind::Lower));
        if script && let Some(range) = self.selection() {
            self.cursor.at = range.end;
            self.cursor.mark = None;
        }
        let held = self.cut();
        if !held.is_empty()
            && let Some(slot) = first(&mut new)
        {
            slot.row = held;
        }
        let (start, count) = (self.cursor.at, new.len());
        self.row_mut().splice(start..start, new);
        let base = self.cursor.path.clone();
        let inside = self.slots().into_iter().find(|path| {
            path.len() > base.len()
                && path.starts_with(&base)
                && (start..start + count).contains(&path[base.len()].0)
                && self.is_empty_slot(path)
        });
        match inside {
            Some(path) => self.enter(path),
            None => self.cursor.at = start + count,
        }
    }

    pub fn insert_source(&mut self, source: &str) {
        if self.is_text() {
            self.step(true, false);
        }
        self.insert(template(source));
    }

    /// 文字を打った。
    pub fn write(&mut self, text: &str) -> Typed {
        if self.is_text() {
            self.cut();
            for c in text.chars().filter(|c| !c.is_control()) {
                let head = match c {
                    '%' | '#' | '&' | '_' | '$' | '{' | '}' => format!("\\{c}"),
                    '\\' | '^' => continue,
                    c => c.to_string(),
                };
                self.insert(vec![Node::leaf(Kind::Atom, head)]);
            }
            return Typed::Done;
        }
        let mut result = Typed::Ignored;
        let mut words = String::new();
        for c in text.chars() {
            // 日本語入力のまま打った英数字も、数式の文字にする。
            let c = match c {
                '！'..='～' => char::from_u32(c as u32 - 0xfee0).unwrap_or(c),
                '−' | 'ー' if words.is_empty() => '-',
                c => c,
            };
            if !c.is_ascii() {
                let mut sign = [0; 4];
                let sign: &str = c.encode_utf8(&mut sign);
                match SYMBOLS.iter().find(|symbol| symbol.sign == sign) {
                    Some(symbol) if words.is_empty() => {
                        self.insert(vec![Node::leaf(Kind::Atom, format!("\\{}", symbol.command))]);
                    }
                    _ => words.push(c),
                }
                result = Typed::Done;
                continue;
            }
            self.words(&mut words);
            match c {
                '^' | '_' => self.script(c),
                '\\' => return Typed::Search,
                '&' => {
                    self.next_cell();
                }
                ' ' | '$' | '~' | '\n' | '\r' | '\t' => continue,
                '%' | '#' | '{' | '}' => {
                    self.insert(vec![Node::leaf(Kind::Atom, format!("\\{c}"))]);
                }
                c => self.insert(vec![Node::leaf(Kind::Atom, c.to_string())]),
            }
            result = Typed::Done;
        }
        self.words(&mut words);
        result
    }

    /// 日本語は、文章の枠に入れる。続けて打てるように、枠の中にとどまる。
    fn words(&mut self, words: &mut String) {
        if !words.is_empty() {
            self.insert_source("\\text{▮}");
            self.write(&std::mem::take(words));
        }
    }

    fn script(&mut self, mark: char) {
        let kind = if mark == '^' { Kind::Upper } else { Kind::Lower };
        // 既にあれば、その枠へ入る。
        if self.selection().is_none() {
            let row = self.row();
            let known = (0..self.cursor.at)
                .rev()
                .take_while(|n| matches!(row[*n].kind, Kind::Upper | Kind::Lower | Kind::Space))
                .find(|n| row[*n].kind == kind);
            if let Some(known) = known {
                let mut path = self.cursor.path.clone();
                path.push((known, 0));
                return self.enter(path);
            }
        }
        self.insert(template(&format!("{mark}{{▮}}")));
    }

    /// Backspace と Delete。
    pub fn delete(&mut self, forward: bool) {
        if self.selection().is_some() {
            self.cut();
            return;
        }
        self.cursor.mark = None;
        let (at, row) = (self.cursor.at, self.row());
        let near = if forward {
            (at..row.len()).find(|n| row[*n].is_visible())
        } else {
            (0..at).rev().find(|n| row[*n].is_visible())
        };
        let Some(near) = near else {
            // 空の部品の中なら、部品ごと消す。中身があれば、外へ出るだけ。
            let Some(parent) = self.parent() else { return };
            let empty = parent.slots.iter().all(Slot::is_blank);
            if parent.kind == Kind::Grid && parent.head.is_empty() {
                if !forward && parent.slots.len() > 1 {
                    self.remove_cell();
                }
                return;
            }
            let (node, _) = self.cursor.path.pop().expect("部品の中にいる");
            self.cursor.at = node + usize::from(forward && !empty);
            if empty {
                self.row_mut().remove(node);
            }
            return;
        };
        let node = &row[near];
        if node.slots.is_empty() || node.slots.iter().all(Slot::is_blank) {
            self.row_mut().remove(near);
            self.cursor.at = if forward { at } else { near };
        } else {
            self.step(forward, false);
        }
    }

    // ---- 行と列 ----

    /// いる場所を囲む行列や複数行。道の長さと、枠の番号。
    fn grid(&self) -> Option<(usize, usize)> {
        (0..self.cursor.path.len()).rev().find_map(|depth| {
            let (node, slot) = self.cursor.path[depth];
            let parent = self.at(&self.cursor.path[..depth])?.get(node)?;
            (parent.kind == Kind::Grid).then_some((depth, slot))
        })
    }

    /// いる行列の、行の数と列の数。
    pub fn size(&self) -> Option<(usize, usize)> {
        let (depth, _) = self.grid()?;
        let grid = self.at(&self.cursor.path[..depth])?.get(self.cursor.path[depth].0)?;
        let lines = grid.lines();
        Some((lines.len(), lines.iter().map(ExactSizeIterator::len).max().unwrap_or(1)))
    }

    /// 列を増やせる行列か。`array` は、列の形の指定と合わなくなる。
    pub fn can_change_columns(&self) -> bool {
        self.grid().is_some_and(|(depth, _)| {
            let row = self.at(&self.cursor.path[..depth]);
            row.and_then(|row| row.get(self.cursor.path[depth].0))
                .is_some_and(|grid| grid.environment().ends_with("matrix"))
        })
    }

    fn change_grid(&mut self, change: impl FnOnce(&mut Node, usize) -> Option<usize>) -> bool {
        let Some((depth, slot)) = self.grid() else { return false };
        let node = self.cursor.path[depth].0;
        let mut copy = self.clone();
        copy.cursor.path.truncate(depth);
        let Some(grid) = copy.row_mut().get_mut(node) else { return false };
        let Some(to) = change(grid, slot) else { return false };
        let mut path = copy.cursor.path.clone();
        path.push((node, to));
        copy.enter(path);
        *self = copy;
        true
    }

    /// 下に行を足す。
    pub fn add_row(&mut self) -> bool {
        self.change_grid(|grid, slot| {
            let lines = grid.lines();
            let line = lines.iter().find(|line| line.contains(&slot))?.clone();
            let lead: Vec<Node> = leading(&grid.slots[line.start].row);
            // 最後の行の後ろに足すときは、終わりの改行を新しい行へ移す。
            let end = line.end - 1;
            let mut trail = Vec::new();
            let mut close = grid.slots[end].close.clone();
            if close.is_empty() {
                let row = &mut grid.slots[end].row;
                while row.len() > 1 && row.last().is_some_and(|node| node.kind == Kind::Space) {
                    trail.insert(0, row.pop().expect("空白がある"));
                }
                grid.slots[end].close =
                    if lead.is_empty() { "\\\\" } else { " \\\\" }.trim().into();
            } else {
                close = "\\\\".into();
            }
            let count = line.len();
            let new = (0..count).map(|column| {
                let mut row = if column == 0 { lead.clone() } else { Vec::new() };
                if column + 1 == count {
                    row.append(&mut trail);
                }
                let last = column + 1 == count;
                Slot {
                    open: String::new(),
                    row,
                    close: if last { close.clone() } else { "&".into() },
                    required: true,
                }
            });
            let new: Vec<_> = new.collect();
            grid.slots.splice(line.end..line.end, new);
            Some(line.end)
        })
    }

    pub fn remove_row(&mut self) -> bool {
        self.change_grid(|grid, slot| {
            let lines = grid.lines();
            if lines.len() < 2 {
                return None;
            }
            let number = lines.iter().position(|line| line.contains(&slot))?;
            let line = lines[number].clone();
            let gone: Vec<Slot> = grid.slots.drain(line.clone()).collect();
            if number + 1 == lines.len() {
                // 前の行が最後になる。
                let last = grid.slots.last_mut()?;
                last.close = gone.last()?.close.clone();
                last.row.extend(trailing(&gone.last()?.row));
                return Some(lines[number - 1].start);
            }
            Some(line.start)
        })
    }

    pub fn add_column(&mut self) -> bool {
        self.can_change_columns()
            && self.change_grid(|grid, slot| {
                let lines = grid.lines();
                let line = lines.iter().position(|line| line.contains(&slot))?;
                let column = slot - lines[line].start;
                for line in lines.iter().rev() {
                    let at = (line.start + column).min(line.end - 1);
                    let close = std::mem::replace(&mut grid.slots[at].close, "&".into());
                    let row = if close == "&" { Vec::new() } else { trailing(&grid.slots[at].row) };
                    if !row.is_empty() {
                        let keep = grid.slots[at].row.len() - row.len();
                        grid.slots[at].row.truncate(keep);
                    }
                    let new = Slot { open: String::new(), row, close, required: true };
                    grid.slots.insert(at + 1, new);
                }
                Some(slot + line + 1)
            })
    }

    pub fn remove_column(&mut self) -> bool {
        self.can_change_columns()
            && self.change_grid(|grid, slot| {
                let lines = grid.lines();
                if lines.iter().any(|line| line.len() < 2) {
                    return None;
                }
                let line = lines.iter().position(|line| line.contains(&slot))?;
                let column = slot - lines[line].start;
                for line in lines.iter().rev() {
                    let at = line.start + column;
                    if at >= line.end {
                        continue;
                    }
                    let gone = grid.slots.remove(at);
                    if at + 1 == line.end {
                        grid.slots[at - 1].close = gone.close;
                        grid.slots[at - 1].row.extend(trailing(&gone.row));
                    }
                }
                Some(slot - line - usize::from(column > 0))
            })
    }

    /// `&`。同じ行の次のセルへ移る。なければ足す。
    fn next_cell(&mut self) -> bool {
        if self.can_change_columns() {
            let last = self.grid().is_some_and(|(depth, slot)| {
                let row = self.at(&self.cursor.path[..depth]).expect("いまいる道");
                row[self.cursor.path[depth].0].slots[slot].close != "&"
            });
            if last {
                return self.add_column();
            }
        }
        self.change_grid(|grid, slot| {
            let mut close = std::mem::replace(&mut grid.slots[slot].close, "&".into());
            if close == "&" {
                return Some(slot + 1);
            }
            let row = trailing(&grid.slots[slot].row);
            let keep = grid.slots[slot].row.len() - row.len();
            grid.slots[slot].row.truncate(keep);
            let new = Slot {
                open: String::new(),
                row,
                close: std::mem::take(&mut close),
                required: false,
            };
            grid.slots.insert(slot + 1, new);
            Some(slot + 1)
        })
    }

    /// 空のセルで Backspace を押した。前のセルとつなぐ。
    fn remove_cell(&mut self) {
        self.change_grid(|grid, slot| {
            let before = slot.checked_sub(1)?;
            let gone = grid.slots.remove(slot);
            let row = &mut grid.slots[before].row;
            row.extend(gone.row.into_iter().filter(Node::is_visible));
            grid.slots[before].close = gone.close;
            if before + 1 == grid.slots.len() && grid.head.is_empty() {
                grid.slots[before].row.push(Node::leaf(Kind::Space, "\n"));
            }
            Some(before)
        });
    }

    /// いまの枠の中身を、ソースで書いたものに替える。
    pub fn replace_all(&mut self, source: &str, lines: bool) {
        *self = Self::new(parse(source, lines));
    }
}

fn leading(row: &[Node]) -> Vec<Node> {
    row.iter().take_while(|node| node.kind == Kind::Space).cloned().collect()
}

fn trailing(row: &[Node]) -> Vec<Node> {
    if !row.iter().any(Node::is_visible) {
        return Vec::new();
    }
    let count = row.iter().rev().take_while(|node| node.kind == Kind::Space).count();
    row[row.len() - count..].to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::formula::{Formula, Shape, matrix};

    fn new() -> Sketch {
        Sketch::new(Vec::new())
    }

    fn source(sketch: &Sketch) -> String {
        write(&sketch.body)
    }

    #[test]
    fn a_fraction_is_filled_with_tab() {
        let mut sketch = new();
        sketch.insert_source("\\frac{▮}{▮}");
        sketch.write("1");
        assert!(sketch.next(true));
        sketch.write("x");
        assert!(sketch.next(true));
        sketch.write("+a");
        assert_eq!(source(&sketch), "\\frac{1}{x}+a");
        assert!(!sketch.next(true));
        assert!(sketch.next(false));
        sketch.write("2");
        assert_eq!(source(&sketch), "\\frac{1}{x2}+a");
    }

    #[test]
    fn scripts_and_wrapping() {
        let mut sketch = new();
        sketch.write("x_i");
        sketch.step(true, false);
        sketch.write("^2");
        assert_eq!(source(&sketch), "x_{i}^{2}");
        sketch.step(true, false);
        // もう一度 `_` を打つと、いまの下付きへ入る。
        sketch.write("_j");
        assert_eq!(source(&sketch), "x_{ij}^{2}");
        sketch.edge(true);
        sketch.cursor = Cursor { path: Vec::new(), at: 3, mark: Some(0) };
        assert_eq!(sketch.selected().unwrap(), "x_{ij}^{2}");
        sketch.insert_source("\\sqrt{▮}");
        assert_eq!(source(&sketch), "\\sqrt{x_{ij}^{2}}");
        sketch.select_all();
        sketch.insert_source("\\frac{▮}{▮}");
        sketch.write("2");
        assert_eq!(source(&sketch), "\\frac{\\sqrt{x_{ij}^{2}}}{2}");
    }

    #[test]
    fn backspace_removes_one_at_a_time() {
        let mut sketch = new();
        sketch.insert_source("\\frac{▮}{▮}");
        sketch.write("a");
        sketch.next(true);
        sketch.write("b");
        sketch.next(true);
        // 部品の外から消すと、まず中へ入る。
        sketch.delete(false);
        assert_eq!(source(&sketch), "\\frac{a}{b}");
        sketch.delete(false);
        assert_eq!(source(&sketch), "\\frac{a}{}");
        sketch.next(false);
        sketch.delete(false);
        assert_eq!(source(&sketch), "\\frac{}{}");
        sketch.delete(false);
        assert_eq!(source(&sketch), "");
        sketch.write("ab");
        sketch.edge(false);
        sketch.delete(true);
        assert_eq!(source(&sketch), "b");
    }

    #[test]
    fn typing_special_letters() {
        let mut sketch = new();
        assert_eq!(sketch.write("ｘ＝≤α%"), Typed::Done);
        assert_eq!(source(&sketch), "x=\\leq\\alpha\\%");
        assert_eq!(sketch.write("\\"), Typed::Search);
        assert_eq!(sketch.write(" "), Typed::Ignored);
        let mut sketch = new();
        sketch.write("速度");
        sketch.write("と 時間");
        assert_eq!(source(&sketch), "\\text{速度と 時間}");
        sketch.step(true, false);
        sketch.write("=v");
        assert_eq!(source(&sketch), "\\text{速度と 時間}=v");
    }

    #[test]
    fn matrices_grow_and_shrink() {
        let mut sketch = new();
        sketch.insert_source(&matrix("pmatrix", 2, 2));
        for letter in ["a", "b", "c", "d"] {
            sketch.write(letter);
            sketch.next(true);
        }
        let square = "\\begin{pmatrix}a&b\\\\c&d\\end{pmatrix}";
        assert_eq!(source(&sketch), square);
        sketch.step(false, false);
        assert_eq!(sketch.size(), Some((2, 2)));
        assert!(sketch.add_row() && sketch.add_column());
        assert_eq!(source(&sketch), "\\begin{pmatrix}a&&b\\\\c&&d\\\\&&\\end{pmatrix}");
        assert!(sketch.remove_column() && sketch.remove_row());
        assert_eq!(source(&sketch), square);
        assert!(sketch.vertical(false) && !sketch.vertical(false) && sketch.vertical(true));
    }

    #[test]
    fn lines_of_aligned_formulas() {
        let mut formula = Formula::blank(Shape::Aligned, "\n");
        let mut sketch = Sketch::new(std::mem::take(&mut formula.body));
        sketch.write("a&=b");
        assert!(sketch.add_row());
        sketch.write("c&=d");
        formula.body = sketch.body.clone();
        assert_eq!(formula.write(), "\\begin{align}\n  a&=b\\\\\n  c&=d\n\\end{align}");
        assert!(!formula.is_unfilled());
        assert!(sketch.remove_row());
        formula.body = sketch.body.clone();
        assert_eq!(formula.write(), "\\begin{align}\n  a&=b\n\\end{align}");
    }

    #[test]
    fn walking_visits_everything_and_comes_back() {
        let text =
            "\\frac{a}{b_i}+\\sqrt[3]{x}\\left(y\\right)\\foo{z}\\begin{matrix}1&2\\end{matrix}";
        let mut sketch = Sketch::new(parse(text, false));
        let end = sketch.cursor.clone();
        let mut steps = 0;
        while !(sketch.cursor.path.is_empty() && sketch.cursor.at == 0) {
            sketch.step(false, false);
            steps += 1;
            assert!(steps < 100);
        }
        for _ in 0..steps {
            sketch.step(true, false);
        }
        assert_eq!(sketch.cursor, end);
        assert_eq!(source(&sketch), text);
    }

    /// 何をどの順で押しても、落ちない。
    #[test]
    fn random_operations_never_fail() {
        let mut seed = 11_u64;
        let mut random = |limit: usize| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as usize % limit
        };
        let sources = ["\\frac{▮}{▮}", "\\sqrt[▮]{▮}", "\\begin{cases}▮&▮\\\\▮&▮\\end{cases}"];
        for round in 0..400 {
            let mut formula = Formula::blank(Shape::Aligned, "\n");
            let aligned = round % 2 == 0;
            let body = if aligned { std::mem::take(&mut formula.body) } else { Vec::new() };
            let mut sketch = Sketch::new(body);
            for _ in 0..60 {
                match random(18) {
                    0 => sketch.insert_source(sources[random(3)]),
                    1 => sketch.insert_source(&matrix("pmatrix", 2, 2)),
                    2 | 3 => _ = sketch.write(["x", "あ", "&", "^", "_", "1"][random(6)]),
                    4 | 5 => sketch.delete(random(2) == 0),
                    6..=8 => sketch.step(random(2) == 0, random(3) == 0),
                    9 | 10 => _ = sketch.next(random(2) == 0),
                    11 => _ = sketch.vertical(random(2) == 0),
                    12 => _ = sketch.add_row(),
                    13 => _ = sketch.remove_row(),
                    14 => _ = sketch.add_column(),
                    15 => _ = sketch.remove_column(),
                    16 => sketch.select_all(),
                    _ => _ = sketch.to_empty(),
                }
                assert!(sketch.at(&sketch.cursor.path).is_some());
                assert!(sketch.cursor.at <= sketch.row().len());
            }
            let text = source(&sketch);
            assert_eq!(write(&parse(&text, aligned)), text);
        }
    }
}
