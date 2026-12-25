//! 数式の画面。枠の式を、記号の表とキーボードで組み立てる。

use std::cell::Cell;
use std::collections::BTreeMap;
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    AnyElement, App, Bounds, ClipboardItem, Context, Div, ElementId, ElementInputHandler, Entity,
    EntityInputHandler, EventEmitter, FocusHandle, Focusable, KeyBinding, MouseButton, Pixels,
    Role, ScrollHandle, Stateful, Subscription, Task, UTF16Selection, Window, canvas, div, img,
    point, prelude::*, px, size,
};
use te_core::formula::{self, Formula, Kind, Node, Pattern, Shape};
use te_core::insert;
use te_core::sketch::{Path, Sketch, Typed};
use te_core::symbols::{self, Group, SYMBOLS, Symbol};

use super::changes::Source;
use super::form::Edits;
use super::grid::difference;
use super::popup::{Body, Popup};
use super::{Cancel, Root};
use crate::editor::{
    Backspace, Copy, Cut, Delete, Down, End, Home, Indent, Left, Newline, Outdent, Paste, Redo,
    Right, SelectAll, SelectLeft, SelectRight, Undo, Up,
};
use crate::input::{self, Changed, TextInput};
use crate::model::Model;
use crate::theme::{Theme, alpha};
use crate::typeset::{Picture, Sample};
use crate::widgets::{button, input_box, link, segment, segments, tip};

const CONTEXT: &str = "Formula";
/// 入力が止まってから組むまで。
const QUIET: Duration = Duration::from_millis(800);
/// これを超えて待たせるときに、更新中と出す。
const SLOW: Duration = Duration::from_secs(1);
const SIZE: f32 = 21.;
const LETTERS: &str = "Cambria";
const SIGNS: &str = "Cambria Math";
const SHAPES: [(Shape, &str); 4] = [
    (Shape::Inline, "文中"),
    (Shape::Display, "独立"),
    (Shape::Numbered, "番号付き"),
    (Shape::Aligned, "複数行"),
];
const GROUPS: [&str; 8] =
    ["よく使う", "定型", "構造", "ギリシャ文字", "演算子", "関係", "矢印", "関数"];
const MATRICES: [(&str, &str); 4] = [
    ("丸括弧の行列", "pmatrix"),
    ("角括弧の行列", "bmatrix"),
    ("行列式", "vmatrix"),
    ("括弧のない行列", "matrix"),
];

pub fn bind_keys(cx: &mut App) {
    let context = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, context),
        KeyBinding::new("delete", Delete, context),
        KeyBinding::new("left", Left, context),
        KeyBinding::new("right", Right, context),
        KeyBinding::new("up", Up, context),
        KeyBinding::new("down", Down, context),
        KeyBinding::new("home", Home, context),
        KeyBinding::new("end", End, context),
        KeyBinding::new("shift-left", SelectLeft, context),
        KeyBinding::new("shift-right", SelectRight, context),
        KeyBinding::new("ctrl-a", SelectAll, context),
        KeyBinding::new("tab", Indent, context),
        KeyBinding::new("shift-tab", Outdent, context),
        KeyBinding::new("enter", Newline, context),
        KeyBinding::new("ctrl-c", Copy, context),
        KeyBinding::new("ctrl-x", Cut, context),
        KeyBinding::new("ctrl-v", Paste, context),
        KeyBinding::new("ctrl-z", Undo, context),
        KeyBinding::new("ctrl-y", Redo, context),
        KeyBinding::new("ctrl-shift-z", Redo, context),
    ]);
}

/// キーで変更の確認へ進む。
pub struct Finished;

impl EventEmitter<Finished> for Board {}

#[derive(Clone, PartialEq)]
struct State {
    formula: Formula,
    sketch: Sketch,
}

pub struct Board {
    model: Entity<Model>,
    focus: FocusHandle,
    /// 開いたときのソース。新しく入れるときは空。
    base: String,
    first: State,
    state: State,
    newline: &'static str,
    past: Vec<State>,
    future: Vec<State>,
    /// 変換中の文字。
    composing: Option<String>,
    caret: Rc<Cell<Option<Bounds<Pixels>>>>,
    scroll: ScrollHandle,
    /// ソースで書いているときの欄。
    source: Option<Entity<TextInput>>,
    query: Entity<TextInput>,
    label: Entity<TextInput>,
    group: usize,
    /// 入れる行列の、行と列の数。
    matrix: (usize, usize),
    /// 最後に組めた絵。
    shown: Option<Picture>,
    /// 組めないので、絵を出さない。
    hidden: bool,
    wanted: Option<Sample>,
    slow: bool,
    wait: Option<Task<()>>,
    _watch: Vec<Subscription>,
}

impl Board {
    fn new(
        model: Entity<Model>,
        formula: Formula,
        base: String,
        newline: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let query = cx.new(|cx| TextInput::new("記号を名前で探す", cx));
        let label = cx.new(|cx| TextInput::new("eq:名前", cx));
        let name = formula.label().unwrap_or("").to_owned();
        label.update(cx, |input, cx| input.set_text(&name, window, cx));
        let watch = vec![
            cx.subscribe(&query, |_, _, _: &Changed, cx| cx.notify()),
            cx.subscribe(&label, |_, _, _: &Changed, cx| cx.notify()),
            cx.observe(&model, |this, _, cx| this.look(cx)),
            cx.on_release(|this, cx| {
                this.model.update(cx, |model, cx| model.stop_typesetting(cx));
            }),
        ];
        let state = State { sketch: Sketch::new(formula.body.clone()), formula };
        let mut board = Self {
            model,
            focus: cx.focus_handle(),
            base,
            first: state.clone(),
            state,
            newline,
            past: Vec::new(),
            future: Vec::new(),
            composing: None,
            caret: Rc::default(),
            scroll: ScrollHandle::new(),
            source: None,
            query,
            label,
            group: 0,
            matrix: (2, 2),
            shown: None,
            hidden: false,
            wanted: None,
            slow: false,
            wait: None,
            _watch: watch,
        };
        board.want(cx);
        board
    }

    /// いまの式。
    fn formula(&self, cx: &App) -> Formula {
        let mut formula = self.state.formula.clone();
        formula.body = self.state.sketch.body.clone();
        if let Some(input) = &self.source {
            let text = input.read(cx).text();
            if text != one_line(&formula::write(&formula.body)) {
                let lines = formula.shape == Shape::Aligned;
                let written =
                    if lines { text.replace("\\\\ ", "\\\\\n  ") } else { text.to_owned() };
                let space = if formula.shape == Shape::Inline { "" } else { self.newline };
                let written = written.trim().replace('\n', self.newline);
                let lead = if space.is_empty() { "" } else { "  " };
                formula.body = formula::parse(&format!("{space}{lead}{written}{space}"), lines);
            }
        }
        if matches!(formula.shape, Shape::Numbered | Shape::Aligned) {
            formula.set_label(Some(self.label.read(cx).text().trim()));
        }
        formula
    }

    pub(super) fn is_filled(&self, cx: &App) -> bool {
        self.state.sketch.body != self.first.sketch.body
            || self.formula(cx).write() != {
                let mut first = self.first.formula.clone();
                first.body = self.first.sketch.body.clone();
                first.write()
            }
    }

    // ---- 操作 ----

    /// 変えた後に、組み直しを予約する。
    fn change(&mut self, cx: &mut Context<Self>, run: impl FnOnce(&mut Self)) {
        let before = self.state.clone();
        run(self);
        if self.state.sketch.body != before.sketch.body || self.state.formula != before.formula {
            self.past.push(before);
            self.future.clear();
            self.want(cx);
        }
        self.reveal(cx);
    }

    fn history(&mut self, redo: bool, cx: &mut Context<Self>) {
        let (from, to) = if redo {
            (&mut self.future, &mut self.past)
        } else {
            (&mut self.past, &mut self.future)
        };
        if let Some(state) = from.pop() {
            to.push(std::mem::replace(&mut self.state, state));
            self.want(cx);
        }
        self.reveal(cx);
    }

    /// カーソルが見える所まで動かす。場所は、描いた後にわかる。
    fn reveal(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(30)).await;
            let _ = this.update(cx, |this, cx| {
                let (Some(caret), view) = (this.caret.get(), this.scroll.bounds()) else { return };
                let mut offset = this.scroll.offset();
                let edge = px(12.);
                let over = |low: Pixels, high: Pixels, start: Pixels, end: Pixels| {
                    if high + edge > end {
                        end - high - edge
                    } else if low - edge < start {
                        start - low + edge
                    } else {
                        px(0.)
                    }
                };
                let (x, y) = (
                    over(caret.left(), caret.right(), view.left(), view.right()),
                    over(caret.top(), caret.bottom(), view.top(), view.bottom()),
                );
                if x != px(0.) || y != px(0.) {
                    offset = point((offset.x + x).min(px(0.)), (offset.y + y).min(px(0.)));
                    this.scroll.set_offset(offset);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn put(&mut self, source: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.change(cx, |this| this.state.sketch.insert_source(source));
        window.focus(&self.focus, cx);
    }

    pub fn write(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let mut typed = Typed::Ignored;
        self.change(cx, |this| typed = this.state.sketch.write(text));
        if typed == Typed::Search {
            window.focus(&self.query.focus_handle(cx), cx);
        }
    }

    pub fn set_shape(&mut self, shape: Shape, window: &mut Window, cx: &mut Context<Self>) {
        self.close_source(window, cx);
        self.change(cx, |this| {
            let mut formula = this.state.formula.clone();
            formula.body = std::mem::take(&mut this.state.sketch.body);
            formula.set_shape(shape, this.newline);
            this.state.sketch = Sketch::new(formula.body.clone());
            formula.body = Vec::new();
            this.state.formula = formula;
        });
        window.focus(&self.focus, cx);
    }

    /// ソースで書く欄を開く。
    pub fn open_source(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = one_line(&formula::write(&self.state.sketch.body));
        let input = cx.new(|cx| TextInput::new("", cx));
        input.update(cx, |input, cx| input.set_text(&text, window, cx));
        self._watch.push(cx.subscribe(&input, |this, _, _: &Changed, cx| {
            this.want(cx);
            cx.notify();
        }));
        window.focus(&input.focus_handle(cx), cx);
        self.source = Some(input);
        cx.notify();
    }

    fn close_source(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.source.is_none() {
            return;
        }
        let body = self.formula(cx).body;
        self.source = None;
        self.change(cx, |this| this.state.sketch = Sketch::new(body));
        window.focus(&self.focus, cx);
    }

    /// 欄を順に移る。
    fn next_place(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let first = self.source.as_ref().map_or(self.focus.clone(), |i| i.focus_handle(cx));
        let mut places = vec![first, self.query.focus_handle(cx)];
        if matches!(self.state.formula.shape, Shape::Numbered | Shape::Aligned) {
            places.push(self.label.focus_handle(cx));
        }
        let now = places.iter().position(|focus| focus.is_focused(window)).unwrap_or(0);
        let count = places.len();
        let next = if forward { now + 1 } else { now + count - 1 } % count;
        if next == 0 {
            self.state.sketch.cursor.mark = None;
        }
        window.focus(&places[next], cx);
        cx.notify();
    }

    /// 探しているものの、最初の1つを入れる。
    fn put_found(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.query.read(cx).text().trim().is_empty() {
            return cx.emit(Finished);
        }
        let Some(source) = self.tiles(cx).into_iter().next().map(|tile| tile.source) else {
            return;
        };
        self.query.update(cx, |input, cx| input.set_text("", window, cx));
        self.put(&source, window, cx);
    }

    // ---- 組んだ見た目 ----

    /// 手が止まったら組む。
    fn want(&mut self, cx: &mut Context<Self>) {
        self.wait = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(QUIET).await;
            let _ = this.update(cx, |this, cx| this.typeset(cx));
        }));
    }

    fn typeset(&mut self, cx: &mut Context<Self>) {
        self.wait = None;
        let formula = self.formula(cx);
        let packages: Vec<_> = formula.packages().into_iter().collect();
        let sample = self.model.read(cx).sample(&formula.sample(), &packages);
        self.hidden = sample.is_none();
        let Some(sample) = sample else {
            self.model.update(cx, |model, cx| model.give_up(cx));
            return cx.notify();
        };
        self.wanted = Some(sample.clone());
        self.slow = false;
        self.look(cx);
        if self.wanted.is_none() {
            self.model.update(cx, |model, cx| model.give_up(cx));
            return;
        }
        let started = self.model.update(cx, |model, cx| model.typeset(sample, cx));
        // ほかのものを組んでいる間は、終わるのを待つ。
        let time = if started { SLOW } else { Duration::from_millis(200) };
        self.wait = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(time).await;
            let _ = this.update(cx, |this, cx| {
                if started {
                    this.wait = None;
                    this.slow = this.wanted.is_some();
                    cx.notify();
                } else {
                    this.typeset(cx);
                }
            });
        }));
    }

    /// 頼んだものが組み上がっていれば出す。
    fn look(&mut self, cx: &mut Context<Self>) {
        let Some(sample) = &self.wanted else { return };
        let Some(picture) = self.model.read(cx).picture(sample) else { return };
        self.wanted = None;
        self.slow = false;
        self.hidden = picture.is_none();
        self.shown = picture.or(self.shown.take());
        cx.notify();
    }

    // ---- 記号の表 ----

    fn tiles(&self, cx: &App) -> Vec<Tile> {
        let query = self.query.read(cx).text().trim().trim_start_matches('\\').to_lowercase();
        let symbol = |symbol: &Symbol| Tile {
            name: symbol.label.into(),
            sign: symbol.sign.into(),
            source: format!("\\{}", symbol.command),
        };
        let part = |part: &Pattern| Tile {
            name: part.name.into(),
            sign: part.sign.into(),
            source: part.source.into(),
        };
        let matrices = || {
            let (rows, columns) = self.matrix;
            MATRICES.map(|(name, environment)| Tile {
                name: name.into(),
                sign: match environment {
                    "pmatrix" => format!("({rows}×{columns})"),
                    "bmatrix" => format!("[{rows}×{columns}]"),
                    "vmatrix" => format!("|{rows}×{columns}|"),
                    _ => format!("{rows}×{columns}"),
                },
                source: formula::matrix(environment, rows, columns),
            })
        };
        if !query.is_empty() {
            let named = formula::PARTS.iter().chain(formula::READY).map(|p| (part(p), p.source));
            let signs = SYMBOLS.iter().map(|s| (symbol(s), s.command));
            let grids = matrices().map(|tile| (tile, ""));
            let mut found: Vec<_> = named
                .chain(grids)
                .chain(signs)
                .filter_map(|(tile, command)| {
                    let command = command.trim_start_matches('\\').to_lowercase();
                    let rank = if tile.name == query || command == query {
                        0
                    } else if tile.name.starts_with(&query) || command.starts_with(&query) {
                        1
                    } else if tile.name.contains(&query) || command.contains(&query) {
                        2
                    } else {
                        return None;
                    };
                    Some((rank, tile))
                })
                .collect();
            found.sort_by_key(|(rank, _)| *rank);
            return found.into_iter().map(|(_, tile)| tile).take(40).collect();
        }
        let of = |group: Group| {
            SYMBOLS.iter().filter(|symbol| symbol.group == group).map(symbol).collect()
        };
        match self.group {
            0 => {
                let parts = formula::COMMON_PARTS.iter().filter_map(|name| {
                    formula::PARTS.iter().find(|part| part.name == *name).map(part)
                });
                let signs = formula::COMMON_SYMBOLS.iter().filter_map(|name| symbols::find(name));
                parts.chain(signs.map(symbol)).collect()
            }
            1 => formula::READY.iter().map(part).chain(matrices()).collect(),
            2 => formula::PARTS.iter().map(part).collect(),
            3 => of(Group::Greek),
            4 => of(Group::Operator),
            5 => of(Group::Relation),
            6 => of(Group::Arrow),
            _ => of(Group::Function),
        }
    }

    // ---- 枠の式の描画 ----

    fn row(
        &self,
        row: &[Node],
        path: &Path,
        size: f32,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let cursor = &self.state.sketch.cursor;
        let here = cursor.path == *path;
        let chosen = here.then(|| self.state.sketch.selection()).flatten();
        let mut items: Vec<AnyElement> = Vec::new();
        let mut number = 0;
        while number < row.len() {
            if here && cursor.at == number {
                items.push(self.caret(size, theme, cx));
            }
            let node = &row[number];
            let on = chosen.as_ref().is_some_and(|range| range.contains(&number));
            // 続く上付きと下付きは、縦に重ねる。
            let scripts = row[number..]
                .iter()
                .take_while(|node| matches!(node.kind, Kind::Upper | Kind::Lower))
                .count();
            let limits = node.takes_limits().then(|| {
                let next = &row[number + 1..];
                next.iter().take_while(|n| matches!(n.kind, Kind::Upper | Kind::Lower)).count()
            });
            if let Some(count) = limits.filter(|count| *count > 0) {
                let inside = here && (number + 1..=number + count).contains(&cursor.at);
                let mut column =
                    div().flex().flex_none().flex_col().items_center().line_height(px(size));
                let script = |kind: Kind, cx: &mut Context<Self>| {
                    let at = (number + 1..=number + count).find(|at| row[*at].kind == kind)?;
                    Some(self.slot(&row[at], path, at, 0, size * 0.68, theme, cx))
                };
                column = column.children(script(Kind::Upper, cx));
                column = column.child(self.node(node, path, number, size, theme, cx));
                column = column.children(script(Kind::Lower, cx));
                items.push(column.when(on, |d| d.bg(alpha(theme.accent, 0.25))).into_any_element());
                if inside {
                    items.push(self.caret(size, theme, cx));
                }
                number += count + 1;
                continue;
            }
            if scripts > 0 {
                let inside = here && (number + 1..number + scripts).contains(&cursor.at);
                let two = row[number..number + scripts].iter().any(|n| n.kind == Kind::Upper)
                    && row[number..number + scripts].iter().any(|n| n.kind == Kind::Lower);
                let mut column = div().flex().flex_none().flex_col().items_start();
                if two {
                    column = column.gap(px(size * 0.3));
                }
                for kind in [Kind::Upper, Kind::Lower] {
                    for (at, node) in row.iter().enumerate().skip(number).take(scripts) {
                        if node.kind == kind {
                            let slot = self.slot(node, path, at, 0, size * 0.68, theme, cx);
                            let shift = px(size * 0.85);
                            column = column.child(match (two, kind) {
                                (true, _) => slot,
                                (_, Kind::Upper) => slot.mb(shift),
                                _ => slot.mt(shift),
                            });
                        }
                    }
                }
                let on = chosen.as_ref().is_some_and(|range| {
                    (number..number + scripts).any(|number| range.contains(&number))
                });
                items.push(column.when(on, |d| d.bg(alpha(theme.accent, 0.25))).into_any_element());
                if inside {
                    items.push(self.caret(size, theme, cx));
                }
                number += scripts;
                continue;
            }
            if node.is_visible() {
                let node = self.node(node, path, number, size, theme, cx);
                items.push(node.when(on, |d| d.bg(alpha(theme.accent, 0.25))).into_any_element());
            }
            number += 1;
        }
        if here && cursor.at >= row.len() {
            items.push(self.caret(size, theme, cx));
        }
        div().flex().flex_none().items_center().children(items)
    }

    fn id(path: &Path, number: usize, slot: Option<usize>) -> ElementId {
        let path: Vec<String> = path.iter().map(|(node, slot)| format!("{node}.{slot}")).collect();
        ElementId::Name(format!("{}/{number}/{slot:?}", path.join("-")).into())
    }

    #[expect(clippy::too_many_arguments, reason = "描く場所と大きさをそのまま渡す")]
    fn slot(
        &self,
        node: &Node,
        path: &Path,
        number: usize,
        slot: usize,
        size: f32,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let mut inner = path.clone();
        inner.push((number, slot));
        let held = &node.slots[slot];
        let (here, blank) = (self.state.sketch.cursor.path == inner, held.is_blank());
        let color = if held.required || here { theme.accent } else { theme.sub };
        let content = self.row(&held.row, &inner, size, theme, cx);
        div()
            .id(Self::id(path, number, Some(slot)))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .min_h(px(size * 1.2))
            .min_w(px(size * 0.5))
            .when(blank, |d| {
                d.min_w(px(size * 0.9))
                    .min_h(px(size * 0.95))
                    .rounded(px(3.))
                    .border_1()
                    .border_dashed()
                    .border_color(color)
            })
            .cursor_text()
            .child(content)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    window.prevent_default();
                    this.state.sketch.enter(inner.clone());
                    window.focus(&this.focus, cx);
                    this.reveal(cx);
                }),
            )
    }

    fn text(&self, text: String, italic: bool, size: f32) -> Div {
        div()
            .flex_none()
            .text_size(px(size))
            .line_height(px(size * 1.25))
            .font_family(if italic { LETTERS } else { SIGNS })
            .when(italic, |d| d.italic())
            .child(text)
    }

    /// 高さに合わせて伸びる括弧。
    fn fence(&self, sign: &str, size: f32, theme: &Theme) -> Option<Div> {
        if sign.is_empty() {
            return None;
        }
        let line = || div().bg(theme.text);
        let (width, thick) = (px(size * 0.32), px(1.3));
        let edge = |left: bool, corner: bool| {
            let mut d = div().relative().flex_none().w(width).mx(px(2.));
            d = d.child(line().absolute().top_0().bottom_0().w(thick).when_else(
                left,
                |d| d.left_0(),
                |d| d.right_0(),
            ));
            for top in [true, false] {
                if corner {
                    d = d.child(line().absolute().left_0().right_0().h(thick).when_else(
                        top,
                        |d| d.top_0(),
                        |d| d.bottom_0(),
                    ));
                }
            }
            d
        };
        let round = |left: bool| {
            let radius = px(size * 0.5);
            div().flex_none().w(width).mx(px(1.)).border_color(theme.text).when_else(
                left,
                |d| d.border_l_1().rounded_l(radius),
                |d| d.border_r_1().rounded_r(radius),
            )
        };
        Some(match sign {
            "(" => round(true),
            ")" => round(false),
            "[" => edge(true, true),
            "]" => edge(false, true),
            "|" => div().flex_none().w(thick).mx(px(3.)).bg(theme.text),
            sign => div().flex_none().flex().items_center().child(self.text(
                sign.to_owned(),
                false,
                size * 1.5,
            )),
        })
    }

    fn node(
        &self,
        node: &Node,
        path: &Path,
        number: usize,
        size: f32,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let base = div().id(Self::id(path, number, None)).flex().flex_none().items_center();
        let line = || div().w_full().h(px(1.3)).my(px(2.)).bg(theme.text);
        let small = size * 0.9;
        let body = match node.kind {
            Kind::Atom if node.takes_limits() || node.command().contains("int") => {
                let (sign, _) = node.sign();
                let large = sign.chars().count() == 1;
                let size = if large { size * 1.5 } else { size };
                base.mx(px(1.)).child(self.text(sign, false, size))
            }
            Kind::Atom => {
                let (sign, italic) = node.sign();
                let symbol = symbols::find(node.command());
                let apart = matches!(node.head.as_str(), "=" | "+" | "-" | "<" | ">" | "*")
                    || symbol.is_some_and(|symbol| {
                        matches!(symbol.group, Group::Relation | Group::Arrow | Group::Function)
                    });
                base.when(apart, |d| d.mx(px(size * 0.16)))
                    .min_w(px(3.))
                    .child(self.text(sign, italic, size))
            }
            Kind::Raw => base
                .px(px(5.))
                .mx(px(2.))
                .rounded(px(5.))
                .bg(theme.ink(0.08))
                .font_family(crate::editor::FONT)
                .text_size(px(size * 0.65))
                .line_height(px(size))
                .child(crate::widgets::source(one_line(&node.head))),
            Kind::Space | Kind::Label => base,
            Kind::Fraction | Kind::Binomial | Kind::Over | Kind::Under => {
                let ruled = node.kind == Kind::Fraction;
                let sizes = match node.kind {
                    Kind::Over => (size * 0.68, size),
                    Kind::Under => (size * 0.68, size),
                    _ => (small, small),
                };
                let first = self.slot(node, path, number, 0, sizes.0, theme, cx);
                let second = self.slot(node, path, number, 1, sizes.1, theme, cx);
                let column = div().flex().flex_none().flex_col().items_center().mx(px(3.));
                let column = if node.kind == Kind::Under {
                    column.child(second).child(first)
                } else {
                    column.child(first).when(ruled, |d| d.child(line())).child(second)
                };
                let fences = node.kind == Kind::Binomial;
                base.items_stretch()
                    .children(fences.then(|| self.fence("(", size, theme)).flatten())
                    .child(column)
                    .children(fences.then(|| self.fence(")", size, theme)).flatten())
            }
            Kind::Root => {
                let last = node.slots.len() - 1;
                let index = (last > 0).then(|| {
                    self.slot(node, path, number, 0, size * 0.55, theme, cx).mb(px(size * 0.6))
                });
                let inner = self.slot(node, path, number, last, size, theme, cx);
                base.mx(px(2.))
                    .children(index)
                    .child(self.text("√".into(), false, size * 1.2))
                    .child(
                        div()
                            .flex_none()
                            .border_t_1()
                            .border_color(theme.text)
                            .pt(px(2.))
                            .px(px(2.))
                            .child(inner),
                    )
            }
            Kind::Accent => {
                let mark = match node.command() {
                    "vec" | "overrightarrow" => Some("→"),
                    "overleftarrow" => Some("←"),
                    "hat" | "widehat" => Some("^"),
                    "tilde" | "widetilde" => Some("~"),
                    "dot" => Some("˙"),
                    "ddot" => Some("¨"),
                    "check" => Some("ˇ"),
                    "breve" => Some("˘"),
                    "acute" => Some("´"),
                    "grave" => Some("`"),
                    "overbrace" | "underbrace" => Some("⏞"),
                    _ => None,
                };
                let below = node.command().starts_with("under");
                let inner = self.slot(node, path, number, 0, size, theme, cx);
                let mark = match mark {
                    Some(mark) => {
                        let mark = if below { "⏟" } else { mark };
                        self.text(mark.into(), false, size * 0.7)
                            .h(px(size * 0.4))
                            .line_height(px(size * 0.5))
                    }
                    None => line(),
                };
                let column = div().flex().flex_none().flex_col().items_center().mx(px(1.));
                base.child(if below {
                    column.child(inner).child(mark)
                } else {
                    column.child(mark).child(inner)
                })
            }
            Kind::Style | Kind::Text | Kind::Group => {
                let inner = self.slot(node, path, number, 0, size, theme, cx);
                let named = node.kind != Kind::Group;
                base.when(named, |d| d.mx(px(1.)).rounded(px(3.)).bg(theme.ink(0.05)).px(px(1.)))
                    .when(node.command().contains("bf") || node.command() == "bm", |d| {
                        d.font_weight(gpui::FontWeight::BOLD)
                    })
                    .child(inner)
            }
            Kind::Upper | Kind::Lower => {
                base.child(self.slot(node, path, number, 0, size * 0.68, theme, cx))
            }
            Kind::Fence => {
                let (left, right) = node.fences();
                base.items_stretch()
                    .children(self.fence(left, size, theme))
                    .child(self.slot(node, path, number, 0, size, theme, cx))
                    .children(self.fence(right, size, theme))
            }
            Kind::Grid => {
                let lines = node.lines();
                let columns = lines.iter().map(ExactSizeIterator::len).max().unwrap_or(1);
                let left = matches!(node.environment(), "" | "aligned" | "split" | "cases");
                let grid = div().flex().flex_none().gap(px(size * 0.5)).children(
                    (0..columns)
                        .map(|column| {
                            let cells = lines.iter().map(|line| {
                                let slot = line.start + column;
                                let cell = line
                                    .contains(&slot)
                                    .then(|| self.slot(node, path, number, slot, small, theme, cx));
                                let height = lines_height(node, line.clone(), small);
                                div()
                                    .flex()
                                    .flex_none()
                                    .items_center()
                                    .h(px(height))
                                    .when(!left, |d| d.justify_center())
                                    .when(left && column == 0 && columns > 1, |d| d.justify_end())
                                    .children(cell)
                            });
                            div().flex().flex_none().flex_col().gap(px(4.)).children(cells)
                        })
                        .collect::<Vec<_>>(),
                );
                let (open, close) = match node.environment() {
                    "pmatrix" => ("(", ")"),
                    "bmatrix" => ("[", "]"),
                    "Bmatrix" => ("{", "}"),
                    "vmatrix" => ("|", "|"),
                    "Vmatrix" => ("‖", "‖"),
                    "cases" | "dcases" => ("{", ""),
                    _ => ("", ""),
                };
                base.items_stretch()
                    .children(self.fence(open, size, theme))
                    .child(grid)
                    .children(self.fence(close, size, theme))
            }
        };
        let path = path.clone();
        body.on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                window.prevent_default();
                this.state.sketch.place(path.clone(), number + 1);
                window.focus(&this.focus, cx);
                this.reveal(cx);
            }),
        )
    }

    /// 変換中の文字とカーソル。場所を、変換の候補を出すために覚える。
    fn caret(&self, size: f32, theme: &Theme, _: &mut Context<Self>) -> AnyElement {
        let place = self.caret.clone();
        div()
            .flex()
            .flex_none()
            .items_center()
            .children(self.composing.clone().map(|text| {
                div().text_size(px(size)).line_height(px(size * 1.25)).underline().child(text)
            }))
            .child(
                div().relative().flex_none().w(px(1.5)).h(px(size * 1.1)).bg(theme.accent).child(
                    canvas(move |bounds, _, _| place.set(Some(bounds)), |_, _, _, _| {})
                        .absolute()
                        .inset_0(),
                ),
            )
            .into_any_element()
    }
}

/// 背の高い中身のある行を、ほかの列とそろえるための高さ。
fn lines_height(node: &Node, line: Range<usize>, size: f32) -> f32 {
    fn height(row: &[Node]) -> f32 {
        let tall = row.iter().map(|node| match node.kind {
            Kind::Fraction | Kind::Binomial => {
                node.slots.iter().map(|slot| height(&slot.row)).sum::<f32>() + 0.3
            }
            Kind::Grid => {
                let lines = node.lines();
                let line = |line: Range<usize>| {
                    node.slots[line].iter().map(|slot| height(&slot.row)).fold(1.3, f32::max)
                };
                lines.into_iter().map(|range| line(range) + 0.2).sum()
            }
            Kind::Upper | Kind::Lower => height(&node.slots[0].row) * 0.68 + 0.85,
            Kind::Atom if node.takes_limits() => 3.4,
            _ => node.slots.iter().map(|slot| height(&slot.row) + 0.3).fold(1.3, f32::max),
        });
        tall.fold(1.3, f32::max)
    }
    node.slots[line].iter().map(|slot| height(&slot.row)).fold(1.3, f32::max) * size
}

fn one_line(text: &str) -> String {
    text.split(['\r', '\n'])
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

struct Tile {
    name: String,
    sign: String,
    source: String,
}

impl Focusable for Board {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.source.as_ref().map_or(self.focus.clone(), |input| input.focus_handle(cx))
    }
}

/// 変換中の文字だけを、入力の仕組みに見せる。
impl EntityInputHandler for Board {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let units: Vec<u16> = self.composing.as_deref()?.encode_utf16().collect();
        String::from_utf16(units.get(range)?).ok()
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let at = self.composing.as_deref().map_or(0, |text| text.encode_utf16().count());
        Some(UTF16Selection { range: at..at, reversed: false })
    }

    fn set_selected_text_range(&mut self, _: Range<usize>, _: &mut Window, _: &mut Context<Self>) {}

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.composing.as_deref().map_or(0, |text| text.encode_utf16().count()))
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.composing.as_deref().map(|text| 0..text.encode_utf16().count())
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.composing.take() {
            self.write(&text, window, cx);
        }
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.composing = None;
        self.write(text, window, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.composing = (!text.is_empty()).then(|| text.to_owned());
        self.reveal(cx);
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(self.caret.get().unwrap_or(Bounds::new(bounds.origin, size(px(1.), px(SIZE)))))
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
        _: gpui::Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

impl Board {
    fn render_picture(&self, theme: &Theme) -> Option<Div> {
        if self.hidden {
            return None;
        }
        let picture = self.shown.as_ref().map(|picture| {
            let (width, height) = picture.size;
            // 長い式は、幅に合わせて縮める。
            div().flex().max_w_full().justify_center().child(
                img(picture.image.clone())
                    .max_w_full()
                    .w(px(width))
                    .max_h(px(height))
                    .object_fit(gpui::ObjectFit::ScaleDown),
            )
        });
        Some(
            div()
                .relative()
                .min_h(px(64.))
                .max_h(px(180.))
                .overflow_hidden()
                .p(px(10.))
                .rounded(px(10.))
                .bg(gpui::white())
                .flex()
                .items_center()
                .justify_center()
                .children(picture)
                .when(self.slow, |d| {
                    d.child(
                        div()
                            .absolute()
                            .right(px(8.))
                            .top(px(4.))
                            .text_size(px(11.))
                            .text_color(gpui::rgb(0x6b6b70))
                            .child("更新中"),
                    )
                })
                .when(theme.dark, |d| d.opacity(0.92)),
        )
    }

    fn render_board(&self, window: &Window, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let focused = self.focus.is_focused(window);
        let content = self.row(&self.state.sketch.body, &Vec::new(), SIZE, theme, cx);
        let blank = !self.state.sketch.body.iter().any(Node::is_visible);
        let (entity, focus) = (cx.entity(), self.focus.clone());
        macro_rules! on {
            ($element:expr, $($action:ident => |$this:ident| $body:expr),+ $(,)?) => {
                $element$(.on_action(cx.listener(|$this, _: &$action, _, cx| {
                    $this.change(cx, |$this| { $body; });
                })))+
            };
        }
        let board = div()
            .id("board")
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .role(Role::Math)
            .aria_label("数式")
            .relative()
            .min_h(px(84.))
            .max_h(px(280.))
            .rounded(px(10.))
            .border_1()
            .border_color(if focused { theme.accent } else { theme.line })
            .cursor_text()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    window.prevent_default();
                    window.focus(&this.focus, cx);
                    this.state.sketch.edge(true);
                    this.reveal(cx);
                }),
            );
        on!(board,
            Backspace => |this| this.state.sketch.delete(false),
            Delete => |this| this.state.sketch.delete(true),
            Left => |this| this.state.sketch.step(false, false),
            Right => |this| this.state.sketch.step(true, false),
            SelectLeft => |this| this.state.sketch.step(false, true),
            SelectRight => |this| this.state.sketch.step(true, true),
            Up => |this| this.state.sketch.vertical(false),
            Down => |this| this.state.sketch.vertical(true),
            Home => |this| this.state.sketch.edge(false),
            End => |this| this.state.sketch.edge(true),
            SelectAll => |this| this.state.sketch.select_all(),
        )
        .on_action(cx.listener(|this, _: &Undo, _, cx| this.history(false, cx)))
        .on_action(cx.listener(|this, _: &Redo, _, cx| this.history(true, cx)))
        .on_action(cx.listener(|this, _: &Indent, window, cx| {
            if this.state.sketch.next(true) {
                this.reveal(cx);
            } else {
                this.next_place(true, window, cx);
            }
        }))
        .on_action(cx.listener(|this, _: &Outdent, window, cx| {
            if this.state.sketch.next(false) {
                this.reveal(cx);
            } else {
                this.next_place(false, window, cx);
            }
        }))
        .on_action(cx.listener(|this, _: &Newline, _, cx| {
            // 行列や複数行の中では行を足し、ほかでは確認へ進む。
            if this.state.sketch.size().is_some() {
                this.change(cx, |this| _ = this.state.sketch.add_row());
            } else {
                cx.emit(Finished);
            }
        }))
        .on_action(cx.listener(|this, _: &Copy, _, cx| {
            if let Some(text) = this.state.sketch.selected() {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
        }))
        .on_action(cx.listener(|this, _: &Cut, _, cx| {
            if let Some(text) = this.state.sketch.selected() {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                this.change(cx, |this| this.state.sketch.delete(false));
            }
        }))
        .on_action(cx.listener(|this, _: &Paste, _, cx| {
            let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else { return };
            let text = one_line(text.trim().trim_matches('$'));
            this.change(cx, |this| this.state.sketch.insert(formula::parse(&text, false)));
        }))
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, (), window, cx| {
                    window.handle_input(&focus, ElementInputHandler::new(bounds, entity), cx);
                },
            )
            .absolute()
            .inset_0(),
        )
        .child(
            div()
                .id("board-scroll")
                .max_h(px(278.))
                .overflow_scroll()
                .track_scroll(&self.scroll)
                .p(px(14.))
                .min_h(px(82.))
                .flex()
                .items_center()
                .when(blank && !focused, |d| {
                    d.child(div().text_color(theme.sub).child("記号を選ぶか、文字を打つ"))
                })
                .when(!blank || focused, |d| d.child(content)),
        )
        .into_any_element()
    }

    fn render_table(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let searching = !self.query.read(cx).text().trim().is_empty();
        let groups = GROUPS.into_iter().enumerate();
        let groups = groups.map(|(number, name)| {
            let on = number == self.group && !searching;
            segment(("group", number), name, on, theme).px(px(9.)).on_click(cx.listener(
                move |this, _, window, cx| {
                    this.group = number;
                    this.query.update(cx, |input, cx| input.set_text("", window, cx));
                    cx.notify();
                },
            ))
        });
        let groups: Vec<_> = groups.collect();
        let tiles = self.tiles(cx);
        let nothing = tiles.is_empty();
        let hover = theme.ink(0.10);
        let tiles = tiles.into_iter().enumerate().map(|(number, tile)| {
            let source = tile.source;
            div()
                .id(("tile", number))
                .role(Role::Button)
                .aria_label(tile.name.clone())
                .flex_none()
                .h(px(34.))
                .min_w(px(38.))
                .px(px(8.))
                .rounded(px(8.))
                .bg(theme.ink(0.04))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(move |style| style.bg(hover))
                .active(|style| style.opacity(0.6))
                .font_family(SIGNS)
                .text_size(px(16.))
                .line_height(px(20.))
                .child(tile.sign)
                .tooltip(tip(tile.name, *theme))
                .on_click(cx.listener(move |this, _, window, cx| {
                    let source = source.clone();
                    this.query.update(cx, |input, cx| input.set_text("", window, cx));
                    this.put(&source, window, cx);
                }))
        });
        let tiles: Vec<_> = tiles.collect();
        let sizes = (self.group == 1 && !searching).then(|| {
            let (rows, columns) = self.matrix;
            let count = |name: &'static str, value: usize, cx: &mut Context<Self>| {
                let [less, more] = [-1, 1].map(|by| {
                    cx.listener(move |this: &mut Self, _: &gpui::ClickEvent, _, cx| {
                        let value =
                            if name == "行" { &mut this.matrix.0 } else { &mut this.matrix.1 };
                        *value = value.saturating_add_signed(by).clamp(1, 9);
                        cx.notify();
                    })
                });
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(name)
                    .child(button((name, 0_usize), "−", false, theme).on_click(less))
                    .child(div().w(px(16.)).text_center().child(value.to_string()))
                    .child(button((name, 1_usize), "+", false, theme).on_click(more))
            };
            div()
                .flex()
                .items_center()
                .gap(px(16.))
                .child("行列")
                .child(count("行", rows, cx))
                .child(count("列", columns, cx))
        });
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .on_action(cx.listener(|this, _: &input::Enter, window, cx| {
                        this.put_found(window, cx);
                    }))
                    .on_action(cx.listener(|this, _: &Cancel, window, cx| {
                        // 探すのをやめて、式に戻る。
                        this.query.update(cx, |input, cx| input.set_text("", window, cx));
                        window.focus(&this.focus, cx);
                        cx.notify();
                    }))
                    .child(input_box(&self.query, theme, cx).w_full()),
            )
            .child(segments("groups", theme, (!searching).then_some(self.group), groups))
            .children(sizes)
            .child(
                div()
                    .id("tiles")
                    .max_h(px(118.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_wrap()
                    .gap(px(4.))
                    .when(nothing, |d| d.child(div().text_color(theme.sub).child("見つかりません")))
                    .children(tiles),
            )
    }

    /// 行列や複数行の中にいるときの、行と列の操作。
    fn render_lines(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<Div> {
        let (rows, columns) = self.state.sketch.size().filter(|_| self.source.is_none())?;
        let wide = self.state.sketch.can_change_columns();
        type Run = fn(&mut Sketch) -> bool;
        let actions: [(&'static str, bool, Run); 4] = [
            ("行を追加", true, Sketch::add_row),
            ("行を削除", rows > 1, Sketch::remove_row),
            ("列を追加", wide, Sketch::add_column),
            ("列を削除", wide && columns > 1, Sketch::remove_column),
        ];
        let actions = actions.into_iter().filter(|(_, on, _)| *on).map(|(name, _, run)| {
            button(name, name, false, theme).on_click(cx.listener(move |this, _, window, cx| {
                this.change(cx, |this| _ = run(&mut this.state.sketch));
                window.focus(&this.focus, cx);
            }))
        });
        Some(div().flex().flex_wrap().gap(px(6.)).children(actions.collect::<Vec<_>>()))
    }
}

impl Render for Board {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::current(&self.model.read(cx).settings, window.appearance());
        let shape = self.state.formula.shape;
        let at = SHAPES.iter().position(|(known, _)| *known == shape);
        let shapes = SHAPES.into_iter().enumerate().map(|(number, (kind, name))| {
            segment(("shape", number), name, kind == shape, &theme)
                .on_click(cx.listener(move |this, _, window, cx| this.set_shape(kind, window, cx)))
        });
        let shapes = segments("shapes", &theme, at, shapes.collect::<Vec<_>>());
        let labelled = matches!(shape, Shape::Numbered | Shape::Aligned);
        let written = self.source.is_some();
        let switch = if written { "枠で書く" } else { "ソースで書く" };
        let field = |name: &'static str| {
            div()
                .flex()
                .items_start()
                .gap(px(12.))
                .child(div().flex_none().w(px(56.)).pt(px(5.)).child(name))
        };
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .on_action(cx.listener(|this, _: &input::Next, window, cx| {
                this.next_place(true, window, cx);
            }))
            .on_action(cx.listener(|this, _: &input::Previous, window, cx| {
                this.next_place(false, window, cx);
            }))
            .on_action(cx.listener(|_, _: &input::Enter, _, cx| cx.emit(Finished)))
            .children(self.render_picture(&theme))
            .child(match &self.source {
                Some(input) => input_box(input, &theme, cx).w_full().into_any_element(),
                None => self.render_board(window, &theme, cx),
            })
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(8.))
                    .child(div().flex_1().min_w_0().children(self.render_lines(&theme, cx)))
                    .child(link("write", switch, &theme).on_click(cx.listener(
                        move |this, _, window, cx| {
                            if written {
                                this.close_source(window, cx);
                            } else {
                                this.open_source(window, cx);
                            }
                        },
                    ))),
            )
            .when(!written, |d| d.child(self.render_table(&theme, cx)))
            .child(field("形").child(shapes))
            .when(labelled, |d| d.child(field("ラベル").child(input_box(&self.label, &theme, cx))))
    }
}

impl Root {
    /// 数式を入れる。カーソルが数式の中にあれば、それを直す。
    pub fn show_formula(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.model.update(cx, |model, _| model.check());
        let model = self.model.read(cx);
        let Some(project) = &model.project else { return };
        let (Some(document), Some(index)) =
            (project.document(&model.current), project.index(&model.current))
        else {
            return;
        };
        let (newline, text) = (document.newline(), document.text());
        let at = model.cursor;
        let known = index.math.iter().find(|math| math.span.start < at && at < math.span.end);
        let (formula, base, target) = match known {
            Some(math) => {
                let name = math.environment.map(|at| index.environments[at].name.as_str());
                (
                    Formula::read(text, math, name),
                    text[math.span.clone()].to_owned(),
                    Some((model.current.clone(), math.span.clone())),
                )
            }
            None => (Formula::blank(Shape::Numbered, newline), String::new(), None),
        };
        let model = self.model.clone();
        let board = cx.new(|cx| Board::new(model, formula, base, newline, window, cx));
        cx.subscribe(&board, |this, board, _: &Finished, cx| {
            let same = |popup: &&Popup| matches!(&popup.body, Body::Formula(b) if *b == board);
            if let Some(popup) = this.popups.iter().find(same) {
                this.active = Some(popup.id);
                this.confirm_formula(cx);
            }
        })
        .detach();
        // 枠を埋めたら、知らせを消す。
        cx.observe(&board, |this, board, cx| {
            let same = |popup: &&mut Popup| matches!(&popup.body, Body::Formula(b) if *b == board);
            if let Some(popup) = this.popups.iter_mut().find(same)
                && popup.message.is_some()
                && popup.refused.is_none()
                && !board.read(cx).formula(cx).is_unfilled()
            {
                popup.message = None;
                cx.notify();
            }
        })
        .detach();
        self.open_popup(Body::Formula(board), target, cx);
    }

    pub fn confirm_formula(&mut self, cx: &mut Context<Self>) {
        let Some(board) = self.board() else { return };
        // 空の枠が残っていれば、そこへ移る。
        if board.read(cx).source.is_none() && board.read(cx).formula(cx).is_unfilled() {
            board.update(cx, |board, cx| {
                board.state.sketch.to_empty();
                board.reveal(cx);
            });
            self.refocus = Some(board.focus_handle(cx));
            if let Some(popup) = self.active_mut() {
                popup.message = Some("空の枠があります".into());
            }
            return cx.notify();
        }
        self.propose(Source::Body, cx);
    }

    pub fn board(&self) -> Option<Entity<Board>> {
        match &self.active()?.body {
            Body::Formula(board) => Some(board.clone()),
            _ => None,
        }
    }

    pub(super) fn formula_edits(
        &self,
        popup: &Popup,
        board: &Board,
        cx: &App,
    ) -> Result<Edits, String> {
        let model = self.model.read(cx);
        let project = model.project.as_ref().ok_or("文書がありません")?;
        let formula = board.formula(cx);
        if formula.is_unfilled() {
            return Err("空の枠があります".into());
        }
        let label = formula.label().unwrap_or("").to_owned();
        if label.contains(['{', '}', '\\', '%', '#', ',']) {
            return Err("ラベルに使えない文字があります".into());
        }
        let known = project
            .files
            .keys()
            .filter_map(|path| project.index(path))
            .any(|index| index.labels.iter().any(|other| other.name == label));
        if known && Some(label.as_str()) != board.first.formula_label() {
            return Err("同じラベルがあります".into());
        }
        let text = formula.write();
        let (file, edit) = if popup.pin.is_some() {
            let (file, span) = self.target_of(popup, cx).ok_or("対象がソースからなくなりました")?;
            let document = project.document(&file).ok_or("文書がありません")?;
            let old = &document.text()[span.clone()];
            if old != board.base {
                return Err("この数式のソースが変わりました。閉じて、もう一度開いてください".into());
            }
            let mut edit = difference(old, &text);
            if edit.range.is_empty() && edit.text.is_empty() {
                return Err("変えるところはありません".into());
            }
            edit.range = span.start + edit.range.start..span.start + edit.range.end;
            (file, edit)
        } else {
            let file = model.current.clone();
            let (document, index) =
                project.document(&file).zip(project.index(&file)).ok_or("文書がありません")?;
            let at = model.cursor;
            if insert::check(document, &index, at, insert::Shape::InMath).is_ok() {
                return Err("数式の中には入れられません".into());
            }
            let edit = if formula.shape == Shape::Inline {
                insert::check(document, &index, at, insert::Shape::Inline)?;
                te_core::document::Edit::insert(at, text)
            } else {
                insert::check(document, &index, at, insert::Shape::Block)?;
                insert::block(document, at, &(text + document.newline()))
            };
            (file, edit)
        };
        let mut edits: Edits = BTreeMap::from([(file, vec![edit])]);
        let before = if board.base.is_empty() {
            Default::default()
        } else {
            let mut first = board.first.formula.clone();
            first.body = board.first.sketch.body.clone();
            first.packages()
        };
        for package in formula.packages().difference(&before) {
            if symbols::is_loaded(&model.facts.packages, package) {
                continue;
            }
            if model.with_rules(|rules| rules.add_package(&mut edits, package)) != Some(true) {
                return Err(format!("最初に読むファイルに {package} を足せません"));
            }
        }
        Ok(edits)
    }

    pub(super) fn render_formula(
        &self,
        popup: &Popup,
        board: &Entity<Board>,
        cx: &mut Context<Self>,
    ) -> Div {
        div().flex().flex_col().gap(px(12.)).child(div().px(px(6.)).child(board.clone())).child(
            self.footer(popup).child(
                button("confirm", "変更を確認", false, &self.theme).on_click(Self::act(
                    popup,
                    cx,
                    |this, _, cx| this.confirm_formula(cx),
                )),
            ),
        )
    }
}

impl State {
    fn formula_label(&self) -> Option<&str> {
        self.formula.label()
    }
}

/// 通し確認用。
#[doc(hidden)]
impl Board {
    pub fn source_text(&self, cx: &App) -> String {
        self.formula(cx).write()
    }

    pub fn is_drawn(&self) -> bool {
        self.shown.is_some() && self.wanted.is_none() && self.wait.is_none()
    }

    pub fn show_group(&mut self, group: usize, cx: &mut Context<Self>) {
        self.group = group;
        cx.notify();
    }

    pub fn name(&mut self, label: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.label.update(cx, |input, cx| input.set_text(label, window, cx));
    }
}
