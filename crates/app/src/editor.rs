//! ソースを書く場所。折り返し・色分け・問題の波線・日本語の変換中の文字を扱う。
//! 見えている行だけを組む。

use std::ops::Range;
use std::path::PathBuf;

use gpui::{
    App, Bounds, ClipboardEntry, ClipboardItem, Context, CursorStyle, ElementId,
    ElementInputHandler, Entity, EntityInputHandler, EventEmitter, FocusHandle, Focusable,
    GlobalElementId, Hitbox, HitboxBehavior, KeyBinding, LayoutId, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Point, ScrollEvent, ShapedLine, SharedString, Style,
    Subscription, TextRun, UTF16Selection, UnderlineStyle, Window, actions, div, fill, font, point,
    prelude::*, px, relative, size,
};
use te_core::document::{Document, Edit};
use te_core::lexer::Kind;
use te_core::project::is_image;
use te_core::rules::Severity;
use unicode_segmentation::UnicodeSegmentation;

use crate::model::{Event, Model};
use crate::theme::{Theme, alpha};
use crate::views::Cancel;
use crate::views::complete::Completing;
use crate::wrap::{cells, wrap};

actions!(
    editor,
    [
        Backspace,
        Delete,
        Left,
        Right,
        Up,
        Down,
        WordLeft,
        WordRight,
        Home,
        End,
        PageUp,
        PageDown,
        DocumentStart,
        DocumentEnd,
        SelectLeft,
        SelectRight,
        SelectUp,
        SelectDown,
        SelectWordLeft,
        SelectWordRight,
        SelectHome,
        SelectEnd,
        SelectDocumentStart,
        SelectDocumentEnd,
        SelectAll,
        Newline,
        Indent,
        Outdent,
        Copy,
        Cut,
        Paste,
        Undo,
        Redo,
        Suggest
    ]
);

const CONTEXT: &str = "Editor";
/// 半角と全角の幅が 1:2 にそろう、Windows 標準の等幅の字。
pub const FONT: &str = "BIZ UDGothic";
/// `FONT` は「\\」を「¥」の形で描くので、この字だけ別の書体にする。
const BACKSLASH_FONT: &str = "Consolas";
const TAB: &str = "    ";
const TOP: f32 = 4.;
const RIGHT: f32 = 14.;

pub fn bind_keys(cx: &mut App) {
    let context = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, context),
        KeyBinding::new("shift-backspace", Backspace, context),
        KeyBinding::new("delete", Delete, context),
        KeyBinding::new("left", Left, context),
        KeyBinding::new("right", Right, context),
        KeyBinding::new("up", Up, context),
        KeyBinding::new("down", Down, context),
        KeyBinding::new("ctrl-left", WordLeft, context),
        KeyBinding::new("ctrl-right", WordRight, context),
        KeyBinding::new("home", Home, context),
        KeyBinding::new("end", End, context),
        KeyBinding::new("pageup", PageUp, context),
        KeyBinding::new("pagedown", PageDown, context),
        KeyBinding::new("ctrl-home", DocumentStart, context),
        KeyBinding::new("ctrl-end", DocumentEnd, context),
        KeyBinding::new("shift-left", SelectLeft, context),
        KeyBinding::new("shift-right", SelectRight, context),
        KeyBinding::new("shift-up", SelectUp, context),
        KeyBinding::new("shift-down", SelectDown, context),
        KeyBinding::new("ctrl-shift-left", SelectWordLeft, context),
        KeyBinding::new("ctrl-shift-right", SelectWordRight, context),
        KeyBinding::new("shift-home", SelectHome, context),
        KeyBinding::new("shift-end", SelectEnd, context),
        KeyBinding::new("ctrl-shift-home", SelectDocumentStart, context),
        KeyBinding::new("ctrl-shift-end", SelectDocumentEnd, context),
        KeyBinding::new("ctrl-a", SelectAll, context),
        KeyBinding::new("enter", Newline, context),
        KeyBinding::new("tab", Indent, context),
        KeyBinding::new("shift-tab", Outdent, context),
        KeyBinding::new("ctrl-c", Copy, context),
        KeyBinding::new("ctrl-x", Cut, context),
        KeyBinding::new("ctrl-v", Paste, context),
        KeyBinding::new("ctrl-z", Undo, context),
        KeyBinding::new("ctrl-y", Redo, context),
        KeyBinding::new("ctrl-shift-z", Redo, context),
        KeyBinding::new("ctrl-space", Suggest, context),
    ]);
}

/// 変換中の文字。確定するまで本文には入れない。
struct Composing {
    at: usize,
    text: String,
    /// `text` の中のカーソル。
    cursor: usize,
}

/// 画面に出す1行。タブを空白に直し、変換中の文字を挟む。
struct Display {
    text: String,
    /// 本文での位置と、`text` での位置。タブと変換中の文字の後ろで増える。
    steps: Vec<(usize, usize)>,
}

impl Display {
    fn new(line: &str, start: usize, composing: Option<&Composing>) -> Self {
        let inserted = composing.filter(|c| (start..=start + line.len()).contains(&c.at));
        if inserted.is_none() && !line.contains('\t') {
            return Self { text: line.to_owned(), steps: vec![(0, 0)] };
        }
        let mut text = String::with_capacity(line.len() + 16);
        let mut steps = vec![(0, 0)];
        for (at, c) in line.char_indices().chain([(line.len(), '\0')]) {
            if let Some(composing) = inserted.filter(|c| c.at == start + at) {
                text.push_str(&composing.text);
                steps.push((at, text.len()));
            }
            match c {
                '\0' if at == line.len() => {}
                '\t' => {
                    text.push_str(TAB);
                    steps.push((at + 1, text.len()));
                }
                c => text.push(c),
            }
        }
        Self { text, steps }
    }

    fn to_display(&self, at: usize) -> usize {
        let step = self.steps.partition_point(|(source, _)| *source <= at).max(1) - 1;
        let (source, display) = self.steps[step];
        display + (at - source)
    }

    fn to_source(&self, at: usize) -> usize {
        let step = self.steps.partition_point(|(_, display)| *display <= at).max(1) - 1;
        let (source, display) = self.steps[step];
        let next = self.steps.get(step + 1).map_or(usize::MAX, |(source, _)| *source);
        (source + (at - display)).min(next)
    }
}

/// 描いた1段。
struct Row {
    line: usize,
    /// 行の表示の中の範囲。
    range: Range<usize>,
    top: Pixels,
    shaped: ShapedLine,
}

struct Layout {
    bounds: Bounds<Pixels>,
    text_left: Pixels,
    rows: Vec<Row>,
}

/// 各行が何段になるか。本文か幅が変わったときだけ作り直す。
#[derive(Default)]
struct Rows {
    key: Option<(String, u64, usize, usize)>,
    /// その行より前の段数。最後に合計が入る。
    before: Vec<u32>,
}

/// URL だけを貼り付けた。
pub struct PastedUrl(pub Range<usize>);

impl EventEmitter<PastedUrl> for Editor {}

/// 貼り付けられた画像のファイル。
pub struct PastedImages(pub Vec<PathBuf>);

impl EventEmitter<PastedImages> for Editor {}

pub struct Editor {
    pub(crate) model: Entity<Model>,
    pub(crate) focus: FocusHandle,
    selection: Range<usize>,
    reversed: bool,
    composing: Option<Composing>,
    /// 上下に動くときに保つ、左からの桁。
    goal: Option<usize>,
    scroll: Pixels,
    /// 次に描くとき、カーソルが見える所まで動かす。真なら中央へ。
    reveal: Option<bool>,
    rows: Rows,
    columns: usize,
    line_height: Pixels,
    layout: Option<Layout>,
    selecting: bool,
    /// 検索で見つかった場所。前から順に並ぶ。
    marks: Vec<Range<usize>>,
    pub(crate) completing: Completing,
    _model: [Subscription; 2],
}

impl Editor {
    pub fn new(model: Entity<Model>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let events = cx.subscribe_in(&model, window, |this, _, event, window, cx| {
            if let Event::Jump(span) = event {
                let span = span.clone().unwrap_or(0..0);
                this.composing = None;
                this.close_list(cx);
                this.selection = span;
                this.reversed = false;
                this.goal = None;
                this.reveal = Some(true);
                this.moved(window, cx);
            } else if let Event::Reloaded(at) = event {
                this.composing = None;
                this.goal = None;
                this.go(*at, false, window, cx);
            }
        });
        let changes = cx.observe(&model, |this, _, cx| {
            this.fit(cx);
            cx.notify();
        });
        // 窓より先に文書が開いていることがある。
        let start = model.read(cx).cursor;
        Self {
            model,
            focus: cx.focus_handle(),
            selection: start..start,
            reversed: false,
            composing: None,
            goal: None,
            scroll: px(0.),
            reveal: Some(true),
            rows: Rows::default(),
            columns: 80,
            line_height: px(24.),
            layout: None,
            selecting: false,
            marks: Vec::new(),
            completing: Completing::default(),
            _model: [events, changes],
        }
    }

    pub fn selection(&self) -> Range<usize> {
        self.selection.clone()
    }

    /// 検索で見つかった場所に、印を付ける。
    pub fn mark(&mut self, marks: Vec<Range<usize>>, cx: &mut Context<Self>) {
        if self.marks != marks {
            self.marks = marks;
            cx.notify();
        }
    }

    pub(crate) fn document<'a>(&self, cx: &'a App) -> Option<&'a Document> {
        let model = self.model.read(cx);
        model.project.as_ref()?.document(&model.current)
    }

    /// 取り消しなどで本文が変わったとき、選択範囲を文字の境目に合わせる。
    fn fit(&mut self, cx: &App) {
        let Some(document) = self.document(cx) else { return };
        let text = document.text();
        let fit = |at: usize| text.floor_char_boundary(at);
        self.selection = fit(self.selection.start)..fit(self.selection.end);
    }

    pub(crate) fn cursor(&self) -> usize {
        if self.reversed { self.selection.start } else { self.selection.end }
    }

    /// カーソルが動いたことを、入力の仕組みと文書の状態に伝える。
    fn moved(&mut self, window: &Window, cx: &mut Context<Self>) {
        let cursor = self.cursor();
        self.model.update(cx, |model, cx| {
            if model.cursor != cursor {
                model.cursor = cursor;
                cx.notify();
            }
        });
        window.notify_text_selection_changed(&self.focus);
        cx.notify();
    }

    pub(crate) fn go(&mut self, to: usize, select: bool, window: &Window, cx: &mut Context<Self>) {
        self.close_list(cx);
        if select {
            let anchor = if self.reversed { self.selection.end } else { self.selection.start };
            self.reversed = to < anchor;
            self.selection = to.min(anchor)..to.max(anchor);
        } else {
            self.selection = to..to;
            self.reversed = false;
        }
        self.reveal = self.reveal.or(Some(false));
        self.moved(window, cx);
    }

    /// 前後の字の切れ目。改行（`\r\n` も）は1字と数える。
    fn beside(&self, at: usize, forward: bool, word: bool, cx: &App) -> usize {
        let Some(document) = self.document(cx) else { return 0 };
        let line = document.line_of(at);
        let range = document.line_range(line);
        let text = document.text();
        let at_in = at - range.start;
        let body = &text[range.clone()];
        if forward {
            if at >= range.end {
                return if line + 1 < document.line_count() {
                    document.line_range(line + 1).start
                } else {
                    at
                };
            }
            let next = if word {
                body.split_word_bound_indices()
                    .map(|(start, piece)| (start + piece.len(), piece))
                    .find(|(end, piece)| *end > at_in && !piece.trim().is_empty())
                    .map(|(end, _)| end)
            } else {
                body[at_in..].graphemes(true).next().map(|piece| at_in + piece.len())
            };
            range.start + next.unwrap_or(body.len())
        } else {
            if at <= range.start {
                return if line > 0 { document.line_range(line - 1).end } else { 0 };
            }
            let previous = if word {
                body.split_word_bound_indices()
                    .take_while(|(start, _)| *start < at_in)
                    .filter(|(_, piece)| !piece.trim().is_empty())
                    .last()
                    .map(|(start, _)| start)
            } else {
                body[..at_in].graphemes(true).next_back().map(|piece| at_in - piece.len())
            };
            range.start + previous.unwrap_or(0)
        }
    }

    fn step(
        &mut self,
        forward: bool,
        word: bool,
        select: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.goal = None;
        let to = if !select && !self.selection.is_empty() && !word {
            if forward { self.selection.end } else { self.selection.start }
        } else {
            self.beside(self.cursor(), forward, word, cx)
        };
        self.go(to, select, window, cx);
    }

    /// 段の中の位置：（行、段、左からの桁）。
    fn place(&self, at: usize, document: &Document) -> (usize, usize, usize) {
        let line = document.line_of(at);
        let range = document.line_range(line);
        let display = Display::new(document.line(line), range.start, None);
        let at = display.to_display(at.min(range.end) - range.start);
        let mut breaks = Vec::new();
        wrap(&display.text, self.columns, &mut breaks);
        let row = breaks.partition_point(|start| *start <= at);
        let start = if row == 0 { 0 } else { breaks[row - 1] };
        (line, row, display.text[start..at].chars().map(cells).sum())
    }

    fn vertical(&mut self, by: isize, select: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(document) = self.document(cx) else { return };
        let (mut line, row, column) = self.place(self.cursor(), document);
        let goal = self.goal.unwrap_or(column);
        let mut row = row as isize + by;
        let mut breaks = Vec::new();
        let mut display;
        loop {
            display = Display::new(document.line(line), document.line_range(line).start, None);
            wrap(&display.text, self.columns, &mut breaks);
            if row < 0 {
                if line == 0 {
                    return self.go(0, select, window, cx);
                }
                line -= 1;
                let above =
                    Display::new(document.line(line), document.line_range(line).start, None);
                wrap(&above.text, self.columns, &mut breaks);
                row += breaks.len() as isize + 1;
            } else if row > breaks.len() as isize {
                if line + 1 == document.line_count() {
                    return self.go(document.text().len(), select, window, cx);
                }
                row -= breaks.len() as isize + 1;
                line += 1;
            } else {
                break;
            }
        }
        let row = row as usize;
        let start = if row == 0 { 0 } else { breaks[row - 1] };
        let end = breaks.get(row).copied().unwrap_or(display.text.len());
        let mut used = 0;
        let mut at = end;
        for (offset, c) in display.text[start..end].char_indices() {
            if used + cells(c) > goal {
                at = start + offset;
                break;
            }
            used += cells(c);
        }
        // 折り返した段の右端は、次の段の左端と同じ位置になるので1字手前にする。
        if at == end && row < breaks.len() {
            at = display.text[start..end]
                .char_indices()
                .next_back()
                .map_or(start, |(o, _)| start + o);
        }
        let to = document.line_range(line).start + display.to_source(at);
        self.go(to, select, window, cx);
        self.goal = Some(goal);
    }

    fn page(&self) -> isize {
        let height = self.layout.as_ref().map_or(px(400.), |layout| layout.bounds.size.height);
        ((height / self.line_height) as isize - 2).max(1)
    }

    fn edge(&mut self, end: bool, select: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(document) = self.document(cx) else { return };
        let range = document.line_range(document.line_of(self.cursor()));
        let body = &document.text()[range.clone()];
        let indent = range.start + body.len() - body.trim_start().len();
        let to = if end {
            range.end
        } else if self.cursor() == indent {
            range.start
        } else {
            indent
        };
        self.goal = None;
        self.go(to, select, window, cx);
    }

    fn whole(&mut self, end: bool, select: bool, window: &mut Window, cx: &mut Context<Self>) {
        let length = self.document(cx).map_or(0, |document| document.text().len());
        self.goal = None;
        self.go(if end { length } else { 0 }, select, window, cx);
    }

    // ---- 編集 ----

    /// 選択を置き換える。
    pub fn insert(
        &mut self,
        text: &str,
        typing: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = self.selection.clone();
        self.replace(range, text, typing, window, cx);
    }

    pub(crate) fn replace(
        &mut self,
        range: Range<usize>,
        text: &str,
        typing: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(newline) = self.document(cx).map(Document::newline) else { return };
        let text = if text.contains(['\r', '\n']) {
            text.replace("\r\n", "\n").replace('\r', "\n").replace('\n', newline)
        } else {
            text.to_owned()
        };
        let end = range.start + text.len();
        self.model.update(cx, |model, cx| model.edit(Edit::new(range, text), typing, cx));
        self.selection = end..end;
        self.reversed = false;
        self.goal = None;
        self.reveal = Some(false);
        window.notify_text_input_changed(&self.focus);
        self.moved(window, cx);
    }

    fn erase(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let mut range = self.selection.clone();
        if range.is_empty() {
            let to = self.beside(range.start, forward, false, cx);
            range = range.start.min(to)..range.start.max(to);
        }
        if !range.is_empty() {
            let open = self.completing.is_open();
            self.replace(range, "", true, window, cx);
            // 出しているときだけ、消した後の文字で集め直す。
            self.suggest_later(open, window, cx);
        }
    }

    /// 前の行の字下げを引き継ぐ。
    fn newline(&mut self, _: &Newline, window: &mut Window, cx: &mut Context<Self>) {
        if self.take_candidate(false, window, cx) {
            return;
        }
        let Some(document) = self.document(cx) else { return };
        let range = document.line_range(document.line_of(self.selection.start));
        let before = &document.text()[range.start..self.selection.start.max(range.start)];
        let indent = &before[..before.len() - before.trim_start_matches([' ', '\t']).len()];
        let text = format!("\n{indent}");
        self.insert(&text, false, window, cx);
    }

    fn indent(&mut self, _: &Indent, window: &mut Window, cx: &mut Context<Self>) {
        if self.take_candidate(true, window, cx) || self.next_stop(window, cx) {
            return;
        }
        self.insert("  ", false, window, cx);
    }

    fn outdent(&mut self, _: &Outdent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(document) = self.document(cx) else { return };
        let start = document.line_range(document.line_of(self.cursor())).start;
        let body = &document.text()[start..];
        let length = if body.starts_with('\t') {
            1
        } else {
            body.bytes().take(2).take_while(|byte| *byte == b' ').count()
        };
        let cursor = self.cursor();
        if length > 0 {
            self.replace(start..start + length, "", false, window, cx);
            self.go(cursor.saturating_sub(length).max(start), false, window, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        let Some(document) = self.document(cx) else { return };
        if !self.selection.is_empty() {
            let text = document.text()[self.selection.clone()].to_owned();
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        self.close_list(cx);
        if !self.selection.is_empty() {
            self.copy(&Copy, window, cx);
            self.insert("", false, window, cx);
        }
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        // 候補は貼り付ける前の文字のものなので、使えなくなる。
        self.close_list(cx);
        let Some(item) = cx.read_from_clipboard() else { return };
        let mut images = Vec::new();
        for entry in item.entries() {
            match entry {
                ClipboardEntry::ExternalPaths(paths) => {
                    images.extend(paths.paths().iter().filter(|path| is_image(path)).cloned());
                }
                ClipboardEntry::String(_) => {
                    images.clear();
                    break;
                }
                ClipboardEntry::Image(_) => {}
            }
        }
        if !images.is_empty() {
            return cx.emit(PastedImages(images));
        }
        if let Some(text) = item.text() {
            let start = self.selection.start;
            self.insert(&text, false, window, cx);
            if let Some(url) = te_core::url::only_url(&text) {
                let lead = text.len() - text.trim_start().len();
                cx.emit(PastedUrl(start + lead..start + lead + url.len()));
            }
        }
    }

    fn history(&mut self, redo: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.close_list(cx);
        if let Some(at) = self.model.update(cx, |model, cx| model.undo(redo, cx)) {
            self.goal = None;
            self.go(at, false, window, cx);
        }
    }

    // ---- マウス ----

    /// 落とされた所へカーソルを移す。
    pub fn go_to_point(
        &mut self,
        position: Point<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let at = self.at_point(position, cx);
        self.go(at, false, window, cx);
    }

    fn at_point(&self, position: Point<Pixels>, cx: &App) -> usize {
        let (Some(layout), Some(document)) = (&self.layout, self.document(cx)) else { return 0 };
        let row =
            layout.rows.iter().rfind(|row| row.top <= position.y).or_else(|| layout.rows.first());
        let Some(row) = row else { return 0 };
        let x = position.x - layout.text_left;
        let at = row.range.start + row.shaped.closest_index_for_x(x).min(row.range.len());
        let range = document.line_range(row.line);
        let display = Display::new(document.line(row.line), range.start, self.composing.as_ref());
        (range.start + display.to_source(at)).min(range.end)
    }

    /// 右ボタン。選んだ範囲の外なら、そこへカーソルを移す。
    fn right_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        let at = self.at_point(event.position, cx);
        if !(self.selection.start <= at && at <= self.selection.end) {
            self.go(at, false, window, cx);
        }
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        self.goal = None;
        let at = self.at_point(event.position, cx);
        if event.click_count == 2 {
            let start = self.beside(self.beside(at, true, false, cx), false, true, cx);
            let end = self.beside(start, true, true, cx);
            self.go(start, false, window, cx);
            return self.go(end, true, window, cx);
        }
        self.selecting = true;
        self.go(at, event.modifiers.shift, window, cx);
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.selecting && event.pressed_button == Some(MouseButton::Left) {
            let at = self.at_point(event.position, cx);
            self.go(at, true, window, cx);
        }
    }

    fn mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.selecting = false;
    }

    fn wheel(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.close_list(cx);
        self.scroll -= event.delta.pixel_delta(self.line_height).y;
        self.reveal = None;
        cx.notify();
    }

    // ---- 段の数え上げ ----

    fn count_rows(&mut self, cx: &App) {
        let model = self.model.read(cx);
        let Some(document) = model.project.as_ref().and_then(|p| p.document(&model.current)) else {
            return;
        };
        let composing = self.composing.as_ref().map_or(0, |c| c.text.len() + 1);
        let key = (model.current.clone(), document.revision(), self.columns, composing);
        if self.rows.key.as_ref() == Some(&key) {
            return;
        }
        let mut before = Vec::with_capacity(document.line_count() + 1);
        let mut total = 0;
        let mut breaks = Vec::new();
        for line in 0..document.line_count() {
            before.push(total);
            let text = document.line(line);
            let start = document.line_range(line).start;
            if text.contains('\t') || self.composing.is_some() {
                let display = Display::new(text, start, self.composing.as_ref());
                wrap(&display.text, self.columns, &mut breaks);
            } else {
                wrap(text, self.columns, &mut breaks);
            }
            total += breaks.len() as u32 + 1;
        }
        before.push(total);
        self.rows = Rows { key: Some(key), before };
    }

    /// 描いた中での、その場所の1字分の枠。
    pub(crate) fn spot(&self, at: usize, cx: &App) -> Option<Bounds<Pixels>> {
        let document = self.document(cx)?;
        let line = document.line_of(at);
        let range = document.line_range(line);
        let display = Display::new(document.line(line), range.start, None);
        let at = display.to_display(at.checked_sub(range.start)?);
        let layout = self.layout.as_ref()?;
        let row = layout.rows.iter().rfind(|row| row.line == line && row.range.start <= at)?;
        let x = layout.text_left + row.shaped.x_for_index(at - row.range.start);
        Some(Bounds::new(point(x, row.top), size(px(1.), self.line_height)))
    }

    /// 変換中の行の文字と、その先頭の本文での位置。
    fn input_line(&self, cx: &App) -> Option<(String, usize)> {
        let document = self.document(cx)?;
        let range = document.line_range(document.line_of(self.cursor()));
        let mut text = document.text()[range.clone()].to_owned();
        if let Some(composing) = &self.composing {
            text.insert_str(
                composing.at.checked_sub(range.start)?.min(text.len()),
                &composing.text,
            );
        }
        Some((text, range.start))
    }
}

fn to_utf16(text: &str, at: usize) -> usize {
    text[..at.min(text.len())].encode_utf16().count()
}

fn from_utf16(text: &str, at: usize) -> usize {
    let mut units = 0;
    for (index, c) in text.char_indices() {
        if units >= at {
            return index;
        }
        units += c.len_utf16();
    }
    text.len()
}

/// 入力の仕組みには、カーソルのある1行だけを文書として見せる。長い文書でも遅くならない。
impl EntityInputHandler for Editor {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let (text, _) = self.input_line(cx)?;
        let (start, end) = (from_utf16(&text, range.start), from_utf16(&text, range.end));
        actual.replace(to_utf16(&text, start)..to_utf16(&text, end));
        Some(text[start..end.max(start)].to_owned())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let (text, start) = self.input_line(cx)?;
        if let Some(composing) = &self.composing {
            let at = to_utf16(&text, composing.at - start + composing.cursor);
            return Some(UTF16Selection { range: at..at, reversed: false });
        }
        let within = |at: usize| to_utf16(&text, at.clamp(start, start + text.len()) - start);
        Some(UTF16Selection {
            range: within(self.selection.start)..within(self.selection.end),
            reversed: self.reversed,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.composing.is_some() {
            return;
        }
        let Some((text, start)) = self.input_line(cx) else { return };
        self.selection =
            start + from_utf16(&text, range.start)..start + from_utf16(&text, range.end);
        self.reversed = false;
        self.moved(window, cx);
    }

    fn text_length_utf16(&mut self, _: &mut Window, cx: &mut Context<Self>) -> Option<usize> {
        self.input_line(cx).map(|(text, _)| text.encode_utf16().count())
    }

    fn marked_text_range(&self, _: &mut Window, cx: &mut Context<Self>) -> Option<Range<usize>> {
        let composing = self.composing.as_ref()?;
        let (text, start) = self.input_line(cx)?;
        let from = composing.at - start;
        Some(to_utf16(&text, from)..to_utf16(&text, from + composing.text.len()))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // 変換中のまま終わったら、見えている文字をそのまま入れる。
        if let Some(composing) = self.composing.take() {
            self.replace(composing.at..composing.at, &composing.text, false, window, cx);
        }
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let composed = self.composing.take().is_some();
        let target = match range {
            Some(range) if !composed => {
                let Some((line, start)) = self.input_line(cx) else { return };
                start + from_utf16(&line, range.start)..start + from_utf16(&line, range.end)
            }
            _ => self.selection.clone(),
        };
        let text = self.model.read(cx).typed(target.start, text);
        self.replace(target, &text, true, window, cx);
        let auto = self.model.read(cx).settings.complete;
        self.suggest_later(!text.is_empty() && (auto || self.completing.is_open()), window, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_list(cx);
        if self.composing.is_none() && !self.selection.is_empty() {
            self.insert("", false, window, cx);
        }
        let cursor = selected.map_or(text.len(), |range| from_utf16(text, range.end));
        self.composing = (!text.is_empty()).then(|| Composing {
            at: self.selection.start,
            text: text.to_owned(),
            cursor,
        });
        self.reveal = Some(false);
        window.notify_text_input_changed(&self.focus);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let (text, start) = self.input_line(cx)?;
        let document = self.document(cx)?;
        let line = document.line_of(start);
        let layout = self.layout.as_ref()?;
        // `text` には変換中の文字が入っているので、タブだけを直せばよい。
        let at = from_utf16(&text, range.start);
        let at = Display::new(&text, 0, None).to_display(at);
        let row = layout.rows.iter().rfind(|row| row.line == line && row.range.start <= at)?;
        let x = layout.text_left + row.shaped.x_for_index(at - row.range.start);
        Some(Bounds::new(point(x, row.top), size(px(1.), self.line_height)))
    }

    fn selection_bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Bounds<Pixels>> {
        self.bounds_for_range(range, bounds, window, cx).into_iter().collect()
    }

    fn character_index_for_point(
        &mut self,
        position: Point<Pixels>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<usize> {
        let at = self.at_point(position, cx);
        let (text, start) = self.input_line(cx)?;
        Some(to_utf16(&text, at.checked_sub(start)?))
    }
}

struct EditorElement {
    editor: Entity<Editor>,
    theme: Theme,
}

struct Prepaint {
    hitbox: Hitbox,
    rows: Vec<Row>,
    numbers: Vec<(ShapedLine, Pixels)>,
    /// 選択・いまの行・カーソル・波線。
    marks: Vec<(Bounds<Pixels>, gpui::Hsla)>,
    waves: Vec<(Point<Pixels>, Pixels, gpui::Hsla)>,
    caret: Option<Bounds<Pixels>>,
    bar: Option<Bounds<Pixels>>,
    text_left: Pixels,
}

impl Element for EditorElement {
    type RequestLayoutState = ();
    type PrepaintState = Prepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Prepaint {
        let theme = self.theme;
        self.editor.update(cx, |editor, cx| editor.arrange(bounds, theme, window, cx))
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        prepaint: &mut Prepaint,
        window: &mut Window,
        cx: &mut App,
    ) {
        let (focus, height) = {
            let editor = self.editor.read(cx);
            (editor.focus.clone(), editor.line_height)
        };
        window.set_cursor_style(CursorStyle::IBeam, &prepaint.hitbox);
        window.handle_input(&focus, ElementInputHandler::new(bounds, self.editor.clone()), cx);
        for (bounds, color) in prepaint.marks.drain(..) {
            window.paint_quad(fill(bounds, color));
        }
        let left = gpui::TextAlign::Left;
        for (number, top) in &prepaint.numbers {
            let x = prepaint.text_left - px(16.) - number.width();
            let _ = number.paint(point(x, *top), height, left, None, window, cx);
        }
        for row in &prepaint.rows {
            let at = point(prepaint.text_left, row.top);
            let _ = row.shaped.paint(at, height, left, None, window, cx);
        }
        for (at, width, color) in prepaint.waves.drain(..) {
            let style = UnderlineStyle { color: Some(color), thickness: px(1.), wavy: true };
            window.paint_underline(at, width, &style);
        }
        if focus.is_focused(window)
            && let Some(caret) = prepaint.caret
        {
            window.paint_quad(fill(caret, self.theme.accent));
        }
        if let Some(bar) = prepaint.bar {
            window.paint_quad(fill(bar, self.theme.ink(0.16)).corner_radii(px(3.)));
        }
        let rows = std::mem::take(&mut prepaint.rows);
        let text_left = prepaint.text_left;
        self.editor.update(cx, |editor, cx| {
            // 窓の大きさが変わると、候補を出す場所がずれる。
            if editor.layout.as_ref().is_some_and(|layout| layout.bounds != bounds) {
                editor.close_list(cx);
            }
            editor.layout = Some(Layout { bounds, text_left, rows });
        });
    }
}

impl Editor {
    fn arrange(
        &mut self,
        bounds: Bounds<Pixels>,
        theme: Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Prepaint {
        let font_size = px(self.model.read(cx).settings.font_size);
        self.line_height = (font_size * 1.8).round();
        let height = self.line_height;
        let base = TextRun {
            len: 0,
            font: font(FONT),
            color: theme.text.into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let shape = |text: String, runs: &[TextRun], window: &Window| {
            window.text_system().shape_line(SharedString::from(text), font_size, runs, None)
        };
        let cell = shape("0".into(), &[TextRun { len: 1, ..base.clone() }], window).width();
        let mut result = Prepaint {
            hitbox: window.insert_hitbox(bounds, HitboxBehavior::Normal),
            rows: Vec::new(),
            numbers: Vec::new(),
            marks: Vec::new(),
            waves: Vec::new(),
            caret: None,
            bar: None,
            text_left: bounds.left(),
        };
        let Some(count) = self.document(cx).map(Document::line_count) else { return result };
        let digits = count.to_string().len().max(3);
        let text_left = bounds.left() + cell * digits as f32 + px(28.);
        result.text_left = text_left;
        let room = bounds.right() - px(RIGHT) - text_left;
        self.columns = ((room / cell) as usize).max(10);
        self.count_rows(cx);

        // 見える位置を決める。
        let cursor = self.cursor();
        let before = std::mem::take(&mut self.rows.before);
        let total = *before.last().unwrap_or(&1);
        let limit = (height * total as f32 - bounds.size.height + height * 3.).max(px(0.));
        if let Some(center) = self.reveal.take()
            && let Some(document) = self.document(cx)
        {
            let (line, row, _) = self.place(cursor, document);
            let top = height * (before[line] as f32 + row as f32);
            let shown = self.scroll..self.scroll + bounds.size.height - height * 2.;
            if top < shown.start || top > shown.end {
                self.scroll = if center {
                    top - bounds.size.height * 0.3
                } else if top < shown.start {
                    top
                } else {
                    top - bounds.size.height + height * 2.
                };
            }
        }
        self.scroll = self.scroll.clamp(px(0.), limit);

        let model = self.model.read(cx);
        let Some(document) = model.project.as_ref().and_then(|p| p.document(&model.current)) else {
            self.rows.before = before;
            return result;
        };
        let origin = bounds.top() + px(TOP) - self.scroll;
        let first_row = (self.scroll / height) as u32;
        let first = before.partition_point(|row| *row <= first_row).saturating_sub(1);
        let current = document.line_of(cursor.min(document.text().len()));
        let problems: Vec<_> = model
            .problems()
            .into_iter()
            .filter(|d| d.file.as_ref() == Some(&model.current))
            .filter_map(|d| Some((d.line?, d.span, d.severity)))
            .collect();
        let mut breaks = Vec::new();
        for (line, above) in before.iter().enumerate().take(count).skip(first) {
            let mut top = origin + height * *above as f32;
            if top > bounds.bottom() {
                break;
            }
            let range = document.line_range(line);
            let display = Display::new(document.line(line), range.start, self.composing.as_ref());
            wrap(&display.text, self.columns, &mut breaks);
            let rows = breaks.len() + 1;
            if line == current && self.selection.is_empty() {
                let row = Bounds::new(
                    point(bounds.left(), top),
                    size(bounds.size.width, height * rows as f32),
                );
                result.marks.push((row, theme.ink(0.035)));
            }
            let color = if line == current { theme.text } else { theme.sub };
            let number = (line + 1).to_string();
            let run = TextRun { len: number.len(), color: color.into(), ..base.clone() };
            result.numbers.push((shape(number, &[run], window), top));

            let runs =
                backslashes(&display.text, self.runs(document, line, &display, &base, &theme));
            let mut from = 0;
            for to in breaks.iter().copied().chain([display.text.len()]) {
                let part = cut(&runs, from..to);
                let shaped = shape(display.text[from..to].to_owned(), &part, window);
                let last = to == display.text.len();
                let x = |at: usize| text_left + shaped.x_for_index(at - from);
                // 見つかった場所。いま選んでいる1つを濃くする。
                let near = self.marks.partition_point(|mark| mark.end < range.start);
                for mark in &self.marks[near..] {
                    if mark.start > range.end {
                        break;
                    }
                    let start = display.to_display(mark.start.max(range.start) - range.start);
                    let end = display.to_display(mark.end.min(range.end) - range.start);
                    let (start, end) = (start.max(from), end.min(to));
                    // 空の一致は、細い線で示す。
                    let (width, on) = (x(end.max(start)) - x(start), *mark == self.selection);
                    if start < end || mark.is_empty() && start <= to && end >= from {
                        let area = size(width.max(px(2.)), height);
                        let color = alpha(theme.accent, if on { 0.45 } else { 0.16 });
                        result.marks.push((Bounds::new(point(x(start), top), area), color));
                    }
                }
                // 選択
                let selected =
                    self.selection.start.max(range.start)..self.selection.end.min(range.end);
                if !self.selection.is_empty() && selected.start <= selected.end {
                    let start = display.to_display(selected.start - range.start).max(from);
                    let end = display.to_display(selected.end - range.start).min(to);
                    // 改行も選んでいることを、半角1つ分で示す。
                    let more = last && self.selection.end > range.end;
                    if start < end || (more && start <= to) {
                        let extra = if more { cell } else { px(0.) };
                        let mark = Bounds::from_corners(
                            point(x(start), top),
                            point(x(end.max(start)) + extra, top + height),
                        );
                        result.marks.push((mark, theme.selection.into()));
                    }
                }
                // 波線
                for (_, span, severity) in problems.iter().filter(|(at, ..)| *at == line) {
                    let indent = display.text.len() - display.text.trim_start().len();
                    let marked = match span {
                        Some(span) if span.start >= range.start && span.start < range.end => {
                            display.to_display(span.start - range.start)
                                ..display.to_display(span.end.min(range.end) - range.start)
                        }
                        _ => indent..display.text.len(),
                    };
                    let (start, end) = (marked.start.max(from), marked.end.min(to));
                    if start < end {
                        let color = match severity {
                            Severity::Error => theme.danger,
                            _ => theme.warning,
                        };
                        let at = point(x(start), top + height - px(5.));
                        result.waves.push((at, x(end) - x(start), color.into()));
                    }
                }
                // カーソル
                let caret = match &self.composing {
                    Some(composing) => composing.at + composing.cursor,
                    None => cursor,
                };
                if line == current && caret >= range.start {
                    let at = match &self.composing {
                        Some(composing) => {
                            let end = display.to_display(composing.at - range.start);
                            end - composing.text.len() + composing.cursor
                        }
                        None => display.to_display(cursor - range.start),
                    };
                    if at >= from && (at < to || last) {
                        let inset = (height - font_size * 1.3) / 2.;
                        result.caret = Some(Bounds::new(
                            point(x(at), top + inset),
                            size(px(2.), height - inset * 2.),
                        ));
                    }
                }
                result.rows.push(Row { line, range: from..to, top, shaped });
                from = to;
                top += height;
            }
        }
        if limit > px(0.) {
            let area = bounds.size.height;
            let length = (area * (area / (area + limit))).max(px(28.));
            let top = bounds.top() + (area - length) * (self.scroll / limit);
            result.bar =
                Some(Bounds::new(point(bounds.right() - px(7.), top), size(px(5.), length)));
        }
        self.rows.before = before;
        result
    }

    /// 字句の種類ごとの色。変換中の文字には下線を引く。
    fn runs(
        &self,
        document: &Document,
        line: usize,
        display: &Display,
        base: &TextRun,
        theme: &Theme,
    ) -> Vec<TextRun> {
        let mut runs: Vec<TextRun> = Vec::new();
        let mut at = 0;
        let mut push = |to: usize, color: gpui::Rgba| {
            if to > at {
                runs.push(TextRun { len: to - at, color: color.into(), ..base.clone() });
                at = to;
            }
        };
        for token in document.tokens(line) {
            let color = match token.kind {
                Kind::Command | Kind::Symbol => theme.command,
                Kind::Comment => theme.sub,
                _ => theme.text,
            };
            // 変換中の文字は、直前の字句の色に含める。
            push(display.to_display(token.end as usize), color);
        }
        push(display.text.len(), theme.text);
        let start = document.line_range(line).start;
        if let Some(composing) = self
            .composing
            .as_ref()
            .filter(|c| (start..=start + document.line(line).len()).contains(&c.at))
        {
            let end = display.to_display(composing.at - start);
            let from = end - composing.text.len();
            let mut marked = cut(&runs, 0..from);
            marked.push(TextRun {
                len: composing.text.len(),
                underline: Some(UnderlineStyle {
                    color: Some(theme.text.into()),
                    thickness: px(1.),
                    wavy: false,
                }),
                ..base.clone()
            });
            marked.extend(cut(&runs, end..display.text.len()));
            return marked;
        }
        runs
    }
}

/// 「\\」のところだけ書体を替える。
pub fn backslashes(text: &str, runs: Vec<TextRun>) -> Vec<TextRun> {
    if !text.contains('\\') {
        return runs;
    }
    let mut result = Vec::with_capacity(runs.len() * 2);
    let mut at = 0;
    for run in runs {
        let end = at + run.len;
        while at < end {
            let special = text.as_bytes()[at] == b'\\';
            let length = text.as_bytes()[at..end]
                .iter()
                .take_while(|byte| (**byte == b'\\') == special)
                .count();
            let font = if special { font(BACKSLASH_FONT) } else { run.font.clone() };
            result.push(TextRun { len: length, font, ..run.clone() });
            at += length;
        }
    }
    result
}

/// 並びから、指定の範囲だけを取り出す。
fn cut(runs: &[TextRun], range: Range<usize>) -> Vec<TextRun> {
    let mut at = 0;
    let mut result = Vec::new();
    for run in runs {
        let (from, to) = (at.max(range.start), (at + run.len).min(range.end));
        if from < to {
            result.push(TextRun { len: to - from, ..run.clone() });
        }
        at += run.len;
    }
    result
}

impl Render for Editor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::current(&self.model.read(cx).settings, window.appearance());
        macro_rules! on {
            ($element:expr, $($action:ident => |$this:ident, $window:ident, $cx:ident| $body:expr),+ $(,)?) => {
                $element$(.on_action(cx.listener(|$this, _: &$action, $window, $cx| $body)))+
            };
        }
        let element = div()
            .id("source")
            .size_full()
            .overflow_hidden()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .role(gpui::Role::MultilineTextInput)
            .aria_label("ソース");
        on!(element,
            Backspace => |this, window, cx| this.erase(false, window, cx),
            Delete => |this, window, cx| this.erase(true, window, cx),
            Left => |this, window, cx| this.step(false, false, false, window, cx),
            Right => |this, window, cx| this.step(true, false, false, window, cx),
            WordLeft => |this, window, cx| this.step(false, true, false, window, cx),
            WordRight => |this, window, cx| this.step(true, true, false, window, cx),
            SelectLeft => |this, window, cx| this.step(false, false, true, window, cx),
            SelectRight => |this, window, cx| this.step(true, false, true, window, cx),
            SelectWordLeft => |this, window, cx| this.step(false, true, true, window, cx),
            SelectWordRight => |this, window, cx| this.step(true, true, true, window, cx),
            Up => |this, window, cx| {
                if !this.move_choice(-1, cx) {
                    this.vertical(-1, false, window, cx)
                }
            },
            Down => |this, window, cx| {
                if !this.move_choice(1, cx) {
                    this.vertical(1, false, window, cx)
                }
            },
            Suggest => |this, window, cx| this.suggest(true, window, cx),
            Cancel => |this, _window, cx| {
                if !this.close_list(cx) {
                    cx.propagate();
                }
            },
            SelectUp => |this, window, cx| this.vertical(-1, true, window, cx),
            SelectDown => |this, window, cx| this.vertical(1, true, window, cx),
            PageUp => |this, window, cx| this.vertical(-this.page(), false, window, cx),
            PageDown => |this, window, cx| this.vertical(this.page(), false, window, cx),
            Home => |this, window, cx| this.edge(false, false, window, cx),
            End => |this, window, cx| this.edge(true, false, window, cx),
            SelectHome => |this, window, cx| this.edge(false, true, window, cx),
            SelectEnd => |this, window, cx| this.edge(true, true, window, cx),
            DocumentStart => |this, window, cx| this.whole(false, false, window, cx),
            DocumentEnd => |this, window, cx| this.whole(true, false, window, cx),
            SelectDocumentStart => |this, window, cx| this.whole(false, true, window, cx),
            SelectDocumentEnd => |this, window, cx| this.whole(true, true, window, cx),
            SelectAll => |this, window, cx| {
                this.whole(false, false, window, cx);
                this.whole(true, true, window, cx);
            },
            Undo => |this, window, cx| this.history(false, window, cx),
            Redo => |this, window, cx| this.history(true, window, cx),
        )
        .on_action(cx.listener(Self::newline))
        .on_action(cx.listener(Self::indent))
        .on_action(cx.listener(Self::outdent))
        .on_action(cx.listener(Self::copy))
        .on_action(cx.listener(Self::cut))
        .on_action(cx.listener(Self::paste))
        .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
        .on_mouse_down(MouseButton::Right, cx.listener(Self::right_down))
        .on_mouse_move(cx.listener(Self::mouse_move))
        .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
        .on_mouse_up_out(MouseButton::Left, cx.listener(Self::mouse_up))
        .on_scroll(cx.listener(Self::wheel))
        .child(EditorElement { editor: cx.entity(), theme })
        .children(self.render_list(theme, window, cx))
    }
}

impl Focusable for Editor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_maps_tabs_and_composition() {
        let composing = Composing { at: 12, text: "にほん".into(), cursor: 9 };
        let display = Display::new("\ta\tb", 10, Some(&composing));
        assert_eq!(display.text, "    aにほん    b");
        assert_eq!(display.to_display(0), 0);
        assert_eq!(display.to_display(1), 4);
        assert_eq!(display.to_display(2), 14);
        assert_eq!(display.to_display(3), 18);
        assert_eq!(display.to_source(4), 1);
        assert_eq!(display.to_source(2), 1);
        assert_eq!(display.to_source(18), 3);
        let plain = Display::new("abc", 0, None);
        assert_eq!((plain.to_display(2), plain.to_source(3)), (2, 3));
    }

    #[test]
    fn utf16_positions() {
        let text = "a目😀b";
        for at in [0, 1, 4, 8, 9] {
            assert_eq!(from_utf16(text, to_utf16(text, at)), at);
        }
    }
}
