//! 1つのファイルの本文と、局所編集・取り消し。

use std::collections::BTreeMap;
use std::ops::Range;
use std::time::Duration;

use similar::{ChangeTag, TextDiff};

use crate::encoding::{self, Encoding};
use crate::lexer::{self, Kind, State, Token, Verbatim};

/// 1か所の置き換え。位置は編集前の本文のバイト数。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    pub range: Range<usize>,
    pub text: String,
}

impl Edit {
    pub fn new(range: Range<usize>, text: impl Into<String>) -> Self {
        Self { range, text: text.into() }
    }

    pub fn insert(at: usize, text: impl Into<String>) -> Self {
        Self::new(at..at, text)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditError {
    /// 編集が重なっているか、文字の途中を指している。
    BadRange,
    /// 許した範囲の外に触れる。
    OutsideTarget(Range<usize>),
    /// 後ろの部分の意味が変わる（コメントや環境に飲み込まれるなど）。
    ChangesSurroundings { line: usize },
}

impl std::fmt::Display for EditError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BadRange => write!(f, "変更する場所を特定できません"),
            Self::OutsideTarget(_) => write!(f, "対象の外に触れるため、変更しませんでした"),
            Self::ChangesSurroundings { line } => {
                write!(f, "{} 行目から後ろの意味が変わるため、変更しませんでした", line + 1)
            }
        }
    }
}

impl std::error::Error for EditError {}

#[derive(Clone, Debug)]
struct Line {
    tokens: Vec<Token>,
    before: State,
    after: State,
}

/// 取り消しの1単位。`edits` は順に当てた置き換えと、消した文字。
#[derive(Clone, Debug)]
struct Change {
    label: String,
    /// 複数のファイルにまたがる変更を、まとめて戻すための番号。
    group: u64,
    edits: Vec<(Edit, String)>,
    /// 続けて打った文字を1つにまとめてよい。
    typing: bool,
    /// 変える前と後の番号。
    revisions: (u64, u64),
}

#[derive(Clone, Debug)]
pub struct Document {
    text: String,
    starts: Vec<usize>,
    lines: Vec<Line>,
    verbatim: Verbatim,
    encoding: Encoding,
    newline: &'static str,
    undo: Vec<Change>,
    redo: Vec<Change>,
    revision: u64,
    saved: u64,
    next: u64,
    relexed: usize,
    pins: BTreeMap<u64, Pin>,
}

/// 本文が変わっても追い続ける範囲。
#[derive(Clone, Debug)]
struct Pin {
    range: Range<usize>,
    /// 消えたときの、元の文字と、残った位置から見た始まり。元に戻れば、また追う。
    lost: Option<(String, isize)>,
}

impl Document {
    pub fn new(text: String, encoding: Encoding, verbatim: Verbatim) -> Self {
        let mut document = Self {
            newline: encoding::newline_of(&text),
            text,
            starts: Vec::new(),
            lines: Vec::new(),
            verbatim,
            encoding,
            undo: Vec::new(),
            redo: Vec::new(),
            revision: 0,
            saved: 0,
            next: 0,
            relexed: 0,
            pins: BTreeMap::new(),
        };
        document.lex_all();
        document
    }

    pub fn from_text(text: &str) -> Self {
        Self::new(text.to_owned(), Encoding::Utf8, Verbatim::default())
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn encoding(&self) -> Encoding {
        self.encoding
    }

    pub fn newline(&self) -> &'static str {
        self.newline
    }

    /// 本文が変わるたびに変わる番号。取り消すと前の番号に戻る。
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn is_modified(&self) -> bool {
        self.revision != self.saved
    }

    pub fn mark_saved(&mut self) {
        self.saved = self.revision;
        if let Some(last) = self.undo.last_mut() {
            last.typing = false;
        }
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>, char> {
        self.encoding.encode(&self.text)
    }

    pub fn verbatim(&self) -> &Verbatim {
        &self.verbatim
    }

    pub fn set_verbatim(&mut self, verbatim: Verbatim) {
        if self.verbatim != verbatim {
            self.verbatim = verbatim;
            self.lex_all();
        }
    }

    // ---- 行 ----

    pub fn line_count(&self) -> usize {
        self.lines.len()
    }

    /// 改行を除いた行の範囲。
    pub fn line_range(&self, line: usize) -> Range<usize> {
        let start = self.starts[line];
        let end = self.starts.get(line + 1).copied().unwrap_or(self.text.len());
        let body = self.text[start..end].trim_end_matches('\n').trim_end_matches('\r');
        start..start + body.len()
    }

    pub fn line(&self, line: usize) -> &str {
        &self.text[self.line_range(line)]
    }

    pub fn tokens(&self, line: usize) -> &[Token] {
        &self.lines[line].tokens
    }

    pub fn line_of(&self, at: usize) -> usize {
        self.starts.partition_point(|start| *start <= at).saturating_sub(1)
    }

    /// 行と、その中の文字数（どちらも 0 から）。
    pub fn position(&self, at: usize) -> (usize, usize) {
        let line = self.line_of(at);
        (line, self.text[self.starts[line]..at].chars().count())
    }

    // ---- 範囲を追う ----

    /// この範囲を、本文の変更に合わせて追う。使い終えたら `unpin` する。
    pub fn pin(&mut self, range: Range<usize>) -> u64 {
        let number = self.pins.last_key_value().map_or(1, |(last, _)| last + 1);
        self.pins.insert(number, Pin { range, lost: None });
        number
    }

    pub fn unpin(&mut self, number: u64) {
        self.pins.remove(&number);
    }

    /// いまの範囲。消えていれば `None`。
    pub fn pinned(&self, number: u64) -> Option<Range<usize>> {
        self.pins.get(&number).filter(|pin| pin.lost.is_none()).map(|pin| pin.range.clone())
    }

    /// `edit` を長さ `new` の文字に置き換える前に、消える範囲の中身を残す。
    fn move_pins(&mut self, edit: &Range<usize>, new: usize) {
        for pin in self.pins.values_mut() {
            let range = pin.range.clone();
            let shift = |at: usize| at + new - edit.len();
            if edit.end <= range.start {
                pin.range = shift(range.start)..shift(range.end);
            } else if edit.start >= range.end {
                // 後ろの変更は関係しない。
            } else if range.start <= edit.start && edit.end <= range.end && *edit != range {
                pin.range.end = shift(range.end);
            } else {
                let text = self.text[range.clone()].to_owned();
                pin.lost = Some((text, range.start as isize - edit.start as isize));
                pin.range = edit.start..edit.start;
            }
        }
    }

    /// 消えた範囲が元の文字に戻っていれば、また追えるようにする。
    fn restore_pins(&mut self, edit: usize) {
        for pin in self.pins.values_mut() {
            let Some((text, offset)) = &pin.lost else { continue };
            // 同じ所に文字が入ったときは、入った文字の始まりから数える。
            for base in [edit, pin.range.start] {
                let Some(start) = base.checked_add_signed(*offset) else { continue };
                let range = start..start + text.len();
                if self.text.get(range.clone()) == Some(text) {
                    *pin = Pin { range, lost: None };
                    break;
                }
            }
        }
    }

    // ---- 編集 ----

    /// 置き換えて、取り消せるようにする。範囲は編集前の位置で、重ならないこと。
    pub fn apply(&mut self, edits: Vec<Edit>, label: &str) -> Result<(), EditError> {
        self.next += 1;
        self.apply_group(edits, label, self.next, false)
    }

    /// 打った文字を入れる。続けて打つと、1回の取り消しにまとまる。
    pub fn type_text(&mut self, edit: Edit) -> Result<(), EditError> {
        self.next += 1;
        let single = edit.text.chars().count() <= 1 && !edit.text.contains('\n');
        self.apply_group(vec![edit], "入力", self.next, single)
    }

    /// 複数のファイルに同じ `group` を渡すと、まとめて戻せる。
    pub fn apply_group(
        &mut self,
        mut edits: Vec<Edit>,
        label: &str,
        group: u64,
        typing: bool,
    ) -> Result<(), EditError> {
        edits.sort_by_key(|edit| (edit.range.start, edit.range.end));
        check(&self.text, &edits)?;
        edits.retain(|edit| self.text[edit.range.clone()] != edit.text);
        if edits.is_empty() {
            return Ok(());
        }
        // 後ろから当てると、前の位置がずれない。
        let mut applied = Vec::with_capacity(edits.len());
        for edit in edits.into_iter().rev() {
            let old = self.replace(edit.range.clone(), &edit.text);
            applied.push((edit, old));
        }
        self.redo.clear();
        let before = self.revision;
        self.next += 1;
        self.revision = self.next;
        if typing && self.join_typing(&applied) {
            return Ok(());
        }
        let revisions = (before, self.revision);
        self.undo.push(Change {
            label: label.to_owned(),
            group,
            edits: applied,
            typing,
            revisions,
        });
        Ok(())
    }

    fn join_typing(&mut self, applied: &[(Edit, String)]) -> bool {
        let [(edit, old)] = applied else { return false };
        let revision = self.revision;
        let Some(last) = self.undo.last_mut().filter(|last| last.typing) else { return false };
        let [(previous, removed)] = &mut last.edits[..] else { return false };
        let end = previous.range.start + previous.text.len();
        if old.is_empty() && !edit.text.is_empty() && edit.range.start == end {
            previous.text.push_str(&edit.text);
            last.revisions.1 = revision;
            return true;
        }
        if edit.text.is_empty() && edit.range.end == end && previous.text.ends_with(old.as_str()) {
            previous.text.truncate(previous.text.len() - old.len());
            last.revisions.1 = revision;
            return true;
        }
        // 続けて消したとき。
        if edit.text.is_empty()
            && previous.text.is_empty()
            && edit.range.end == previous.range.start
        {
            removed.insert_str(0, old);
            previous.range.start = edit.range.start;
            last.revisions.1 = revision;
            return true;
        }
        false
    }

    /// ほかのアプリが保存した内容に合わせる。違う行だけを変え、1回の取り消しで前に戻せる。
    /// `at` のあった行に合わせて動かした位置を返す。
    pub fn reload(&mut self, text: &str, encoding: Encoding, at: usize) -> usize {
        let edits = line_edits(&self.text, text);
        let at = carry(&self.text, &edits, at);
        // 範囲は、いまの本文の行から作っている。
        let applied = self.apply(edits, "ほかのアプリの変更");
        debug_assert!(applied.is_ok() && self.text == text);
        self.encoding = encoding;
        self.newline = encoding::newline_of(text);
        self.mark_saved();
        self.text.floor_char_boundary(at)
    }

    pub fn undo_label(&self) -> Option<&str> {
        self.undo.last().map(|change| change.label.as_str())
    }

    pub fn undo_group(&self) -> Option<u64> {
        self.undo.last().map(|change| change.group)
    }

    pub fn redo_group(&self) -> Option<u64> {
        self.redo.last().map(|change| change.group)
    }

    /// 戻した場所を返す。
    pub fn undo(&mut self) -> Option<usize> {
        let change = self.undo.pop()?;
        let mut at = 0;
        for (edit, old) in change.edits.iter().rev() {
            at = edit.range.start + old.len();
            self.replace(edit.range.start..edit.range.start + edit.text.len(), old);
        }
        self.revision = change.revisions.0;
        self.redo.push(change);
        Some(at)
    }

    pub fn redo(&mut self) -> Option<usize> {
        let mut change = self.redo.pop()?;
        let mut at = 0;
        for (edit, _) in &change.edits {
            at = edit.range.start + edit.text.len();
            self.replace(edit.range.clone(), &edit.text);
        }
        change.typing = false;
        self.revision = change.revisions.1;
        self.undo.push(change);
        Some(at)
    }

    /// 本文を置き換え、消えた文字を返す。変わった行だけを解析し直す。
    fn replace(&mut self, range: Range<usize>, new: &str) -> String {
        let first = self.line_of(range.start);
        let last = self.line_of(range.end);
        let old = self.text[range.clone()].to_owned();
        self.move_pins(&range, new.len());
        self.text.replace_range(range.clone(), new);
        self.restore_pins(range.start);

        let begin = self.starts[first];
        let tail = self.starts.get(last + 1).map(|start| start + new.len() - old.len());
        let region = &self.text[begin..tail.unwrap_or(self.text.len())];
        let mut starts = vec![begin];
        starts.extend(region.match_indices('\n').map(|(at, _)| begin + at + 1));
        if tail.is_some() {
            starts.pop();
        }
        let count = starts.len();
        self.starts.splice(first..=last, starts);
        for start in &mut self.starts[first + count..] {
            *start = *start + new.len() - old.len();
        }

        let before = self.lines[first].before.clone();
        let blank = Line { tokens: Vec::new(), before: State::Normal, after: State::Normal };
        self.lines.splice(first..=last, std::iter::repeat_n(blank, count));
        self.lex_from(first, count, before);
        old
    }

    fn lex_all(&mut self) {
        self.starts =
            std::iter::once(0).chain(self.text.match_indices('\n').map(|(at, _)| at + 1)).collect();
        let blank = Line { tokens: Vec::new(), before: State::Normal, after: State::Normal };
        self.lines = vec![blank; self.starts.len()];
        self.lex_from(0, self.starts.len(), State::Normal);
    }

    /// `first` から少なくとも `count` 行を解析し、状態が前と同じになったら止める。
    fn lex_from(&mut self, first: usize, count: usize, mut state: State) {
        self.relexed = 0;
        for line in first..self.lines.len() {
            if line >= first + count && self.lines[line].before == state {
                break;
            }
            let (tokens, after) = lexer::lex_line(self.line(line), &state, &self.verbatim);
            self.lines[line] = Line { tokens, before: state, after: after.clone() };
            state = after;
            self.relexed += 1;
        }
    }

    /// 直前の編集で解析し直した行数。
    pub fn relexed_lines(&self) -> usize {
        self.relexed
    }

    // ---- 確認 ----

    /// 編集後の本文と差分を作る。`target` の外が変わるなら断る。元の文書は変えない。
    pub fn preview(&self, edits: &[Edit], target: Range<usize>) -> Result<Preview, EditError> {
        let text = self.trial(edits, target)?;
        Ok(Preview { hunks: hunks(&self.text, &text), text })
    }

    /// 編集後の本文。`target` の外が変わるなら断る。
    pub(crate) fn trial(&self, edits: &[Edit], target: Range<usize>) -> Result<String, EditError> {
        let mut sorted = edits.to_vec();
        sorted.sort_by_key(|edit| (edit.range.start, edit.range.end));
        check(&self.text, &sorted)?;
        for edit in &sorted {
            if edit.range.start < target.start || edit.range.end > target.end {
                return Err(EditError::OutsideTarget(edit.range.clone()));
            }
        }
        let mut after =
            Self { undo: Vec::new(), redo: Vec::new(), pins: BTreeMap::new(), ..self.clone() };
        for edit in sorted.iter().rev() {
            after.replace(edit.range.clone(), &edit.text);
        }
        // 対象より後ろの行は、同じ字句のまま残っていなければならない。
        let line = self.line_of(target.end);
        let tail = self.lines.len() - line - 1;
        let shifted = after.lines.len().checked_sub(tail).ok_or(EditError::BadRange)?;
        for offset in 0..tail {
            let old = &self.lines[line + 1 + offset];
            let new = &after.lines[shifted + offset];
            if old.tokens != new.tokens || old.after != new.after {
                return Err(EditError::ChangesSurroundings { line: line + 1 + offset });
            }
        }
        if tail == 0
            && self.lines[line].after
                != after.lines.last().map(|l| l.after.clone()).unwrap_or_default()
        {
            return Err(EditError::ChangesSurroundings { line });
        }
        // 同じ行の続きがコメントに飲み込まれないこと。
        let rest = target.end..self.line_range(line).end.max(target.end);
        let moved = after.text.len() - (self.text.len() - target.end);
        if self.kinds_in(rest.clone()) != after.kinds_in(moved..moved + rest.len()) {
            return Err(EditError::ChangesSurroundings { line });
        }
        Ok(after.text)
    }

    /// 範囲の中の字句の種類。範囲の端で切れるものは、中にある分だけを数える。
    fn kinds_in(&self, range: Range<usize>) -> Vec<(Kind, usize)> {
        if range.is_empty() {
            return Vec::new();
        }
        let line = self.line_of(range.start);
        let start = self.starts[line];
        self.lines[line]
            .tokens
            .iter()
            .filter_map(|token| {
                let from = (start + token.start as usize).max(range.start);
                let to = (start + token.end as usize).min(range.end);
                (from < to).then(|| (token.kind, to - from))
            })
            .collect()
    }
}

fn check(text: &str, edits: &[Edit]) -> Result<(), EditError> {
    let mut end = 0;
    for edit in edits {
        let Range { start, end: to } = edit.range;
        if start < end || to < start || !text.is_char_boundary(start) || !text.is_char_boundary(to)
        {
            return Err(EditError::BadRange);
        }
        end = to;
    }
    if end > text.len() { Err(EditError::BadRange) } else { Ok(()) }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preview {
    pub text: String,
    pub hunks: Vec<Hunk>,
}

/// 続いて変わった行のまとまり。行番号は 0 から。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hunk {
    pub old_line: usize,
    pub new_line: usize,
    pub lines: Vec<(Side, String)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Same,
    Removed,
    Added,
}

/// `old` を `new` にする、行ごとの置き換え。
fn line_edits(old: &str, new: &str) -> Vec<Edit> {
    // 大きく変わった文書でも、画面を止めない。
    let diff = TextDiff::configure().timeout(Duration::from_millis(200)).diff_lines(old, new);
    let (mut edits, mut at) = (Vec::new(), 0);
    let mut open: Option<Edit> = None;
    for change in diff.iter_all_changes() {
        if change.tag() == ChangeTag::Equal {
            edits.extend(open.take());
            at += change.value().len();
            continue;
        }
        let edit = open.get_or_insert_with(|| Edit::insert(at, ""));
        if change.tag() == ChangeTag::Delete {
            at += change.value().len();
            edit.range.end = at;
        } else {
            edit.text.push_str(change.value());
        }
    }
    edits.extend(open);
    edits
}

/// 編集の後の、`at` のあった行の位置。その行が変わったら、近い行の同じ桁にする。
fn carry(text: &str, edits: &[Edit], at: usize) -> usize {
    let mut moved = 0;
    for edit in edits {
        let Range { start, end } = edit.range;
        if end > at {
            if start > at {
                break;
            }
            let before = &text[start..at];
            let line = before.matches('\n').count();
            let column = before.rsplit('\n').next().unwrap_or("").chars().count();
            let lines: Vec<&str> = edit.text.split_inclusive('\n').collect();
            let line = line.min(lines.len().saturating_sub(1));
            let above: usize = lines[..line].iter().map(|line| line.len()).sum();
            let own = lines.get(line).map_or("", |line| line.trim_end_matches(['\r', '\n']));
            let column = own.char_indices().nth(column).map_or(own.len(), |(at, _)| at);
            return (start as isize + moved) as usize + above + column;
        }
        moved += edit.text.len() as isize - (end - start) as isize;
    }
    at.saturating_add_signed(moved)
}

pub fn hunks(old: &str, new: &str) -> Vec<Hunk> {
    let diff = TextDiff::from_lines(old, new);
    diff.grouped_ops(1)
        .iter()
        .map(|group| {
            let lines = group
                .iter()
                .flat_map(|op| diff.iter_changes(op))
                .map(|change| {
                    let side = match change.tag() {
                        ChangeTag::Equal => Side::Same,
                        ChangeTag::Delete => Side::Removed,
                        ChangeTag::Insert => Side::Added,
                    };
                    (side, change.value().trim_end_matches(['\r', '\n']).to_owned())
                })
                .collect();
            let first = &group[0];
            Hunk { old_line: first.old_range().start, new_line: first.new_range().start, lines }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn same_as_fresh(document: &Document) {
        let fresh = Document::from_text(document.text());
        assert_eq!(document.starts, fresh.starts);
        for line in 0..fresh.line_count() {
            assert_eq!(document.tokens(line), fresh.tokens(line), "{line}");
        }
    }

    #[test]
    fn reloading_keeps_the_line_and_the_history() {
        let old = "一\n二\nここを見る\n四\n";
        let mut document = Document::from_text(old);
        document.apply(vec![Edit::insert(0, "零\n")], "x").unwrap();
        document.mark_saved();
        let text = document.text().to_owned();
        let at = text.find("見る").unwrap();
        let revision = document.revision();
        // 前の行が増え、後ろの行が消えても、同じ文字の所にいる。
        let new = "零\n足した行\n一\n二\nここを見る\n";
        let moved = document.reload(new, Encoding::Utf8, at);
        assert_eq!(&document.text()[moved..], "見る\n");
        assert_eq!(document.text(), new);
        assert!(!document.is_modified() && document.revision() != revision);
        same_as_fresh(&document);
        // その行が変わったら、同じ桁。
        let moved =
            document.reload(&new.replace("ここを見る", "そこを読む"), Encoding::Utf8, moved);
        assert_eq!(&document.text()[moved..], "読む\n");
        // 消えたら、近い所。短くなっても、範囲を出ない。
        let kept = document.reload("零", Encoding::Utf8, moved);
        assert!(document.text().is_char_boundary(kept));
        document.reload("", Encoding::Utf8, kept);
        for _ in 0..4 {
            document.undo().unwrap();
        }
        assert_eq!(document.text(), text);
        assert!(document.is_modified());
        // 同じ内容なら、何も残さない。
        let revision = document.revision();
        assert_eq!(document.reload(&text, Encoding::Utf8, at), at);
        assert_eq!(document.revision(), revision);
        // 改行の種類だけの違いも合わせる。
        document.reload(&text.replace('\n', "\r\n"), Encoding::Utf8, 0);
        assert_eq!(document.newline(), "\r\n");
    }

    #[test]
    fn incremental_result_matches_a_full_parse() {
        // 決まった手順の擬似乱数で、いろいろな置き換えを試す。
        let pieces = [
            "\n",
            "\r\n",
            "a",
            "\\begin{verbatim}",
            "\\end{verbatim}",
            "%",
            "{",
            "}",
            "目的",
            "",
            "\\section{x}\n",
            "\\verb|",
            "$",
        ];
        let mut document =
            Document::from_text("\\section{目的}\n本文\n\\begin{verbatim}\n%{\n\\end{verbatim}\n");
        let mut seed = 7_u64;
        let mut random = |limit: usize| {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) as usize % limit
        };
        let boundary = |text: &str, mut at: usize| {
            while !text.is_char_boundary(at) {
                at -= 1;
            }
            at
        };
        for _ in 0..600 {
            let length = document.text().len();
            let start = boundary(document.text(), random(length + 1));
            let end = boundary(document.text(), (start + random(12)).min(length)).max(start);
            let piece = pieces[random(pieces.len())];
            document.apply(vec![Edit::new(start..end, piece)], "x").unwrap();
            same_as_fresh(&document);
        }
        let last = document.text().to_owned();
        while document.undo().is_some() {}
        same_as_fresh(&document);
        assert!(document.text().starts_with("\\section{目的}\n本文"));
        while document.redo().is_some() {}
        assert_eq!(document.text(), last);
    }

    #[test]
    fn typing_relexes_one_line_only() {
        let mut document = Document::from_text(&"本文の行\n".repeat(5000));
        document.type_text(Edit::insert(0, "a")).unwrap();
        assert_eq!(document.relexed_lines(), 1);
    }

    #[test]
    fn several_edits_undo_as_one() {
        let mut document = Document::from_text("a、b、c。");
        let edits =
            document.text().match_indices('、').map(|(at, s)| Edit::new(at..at + s.len(), "，"));
        let edits = edits.collect();
        document.apply(edits, "句読点").unwrap();
        assert_eq!(document.text(), "a，b，c。");
        document.undo();
        assert_eq!(document.text(), "a、b、c。");
        assert!(document.undo().is_none());
    }

    #[test]
    fn typing_joins_and_save_splits() {
        let mut document = Document::from_text("");
        for (at, c) in "abc".chars().enumerate() {
            document.type_text(Edit::insert(at, c.to_string())).unwrap();
        }
        document.mark_saved();
        assert!(!document.is_modified());
        document.type_text(Edit::insert(3, "d")).unwrap();
        assert!(document.is_modified());
        document.undo();
        assert_eq!(document.text(), "abc");
        assert!(!document.is_modified());
        document.undo();
        assert!(document.is_modified());
        assert_eq!(document.text(), "");
    }

    #[test]
    fn preview_refuses_what_leaks_out() {
        let document = Document::from_text("a {b} c\nnext\n\\begin{x}\n");
        assert!(matches!(
            document.preview(&[Edit::new(0..1, "z")], 2..5),
            Err(EditError::OutsideTarget(_))
        ));
        assert!(matches!(
            document.preview(&[Edit::new(3..4, "50% ")], 2..5),
            Err(EditError::ChangesSurroundings { .. })
        ));
        assert!(matches!(
            document.preview(&[Edit::new(3..4, "\\begin{verbatim}")], 2..5),
            Err(EditError::ChangesSurroundings { .. })
        ));
        let preview = document.preview(&[Edit::new(3..4, "目的")], 2..5).unwrap();
        assert_eq!(preview.text, "a {目的} c\nnext\n\\begin{x}\n");
        assert_eq!(preview.hunks.len(), 1);
    }

    #[test]
    fn pins_follow_the_text() {
        let mut document = Document::from_text("ab[cd]ef");
        let pin = document.pin(2..6);
        let read =
            |document: &Document| document.pinned(pin).map(|r| document.text()[r].to_owned());
        document.apply(vec![Edit::insert(0, "xx"), Edit::insert(2, "y")], "x").unwrap();
        assert_eq!(read(&document).unwrap(), "[cd]");
        document.apply(vec![Edit::insert(6, "z")], "x").unwrap();
        assert_eq!(read(&document).unwrap(), "[zcd]");
        document.apply(vec![Edit::insert(10, "後")], "x").unwrap();
        assert_eq!(read(&document).unwrap(), "[zcd]");
        document.apply(vec![Edit::new(0..document.text().len(), "")], "x").unwrap();
        assert_eq!(read(&document), None);
        document.undo();
        assert_eq!(read(&document).unwrap(), "[zcd]");
        // 端だけが消えても、戻せばまた追う。
        document.apply(vec![Edit::new(4..7, "")], "x").unwrap();
        assert_eq!(read(&document), None);
        document.apply(vec![Edit::insert(0, "前")], "x").unwrap();
        document.undo();
        document.undo();
        assert_eq!(read(&document).unwrap(), "[zcd]");
        document.unpin(pin);
        assert_eq!(document.pinned(pin), None);
    }

    #[test]
    fn overlapping_or_split_characters_are_refused() {
        let mut document = Document::from_text("目的");
        assert_eq!(document.apply(vec![Edit::new(1..3, "")], "x"), Err(EditError::BadRange));
        let overlapping = vec![Edit::new(0..3, ""), Edit::new(0..6, "")];
        assert_eq!(document.apply(overlapping, "x"), Err(EditError::BadRange));
        assert_eq!(document.apply(vec![Edit::new(9..9, "")], "x"), Err(EditError::BadRange));
        assert_eq!(document.text(), "目的");
    }
}
