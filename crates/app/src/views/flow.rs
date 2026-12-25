//! フローチャートの画面。手順の一覧を書くと、位置は自動で決まる。

use std::cell::Cell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    AnyElement, App, Bounds, Context, Div, Entity, EventEmitter, FocusHandle, Focusable,
    FontWeight, KeyBinding, PathBuilder, Pixels, Rgba, Role, ScrollHandle, Stateful, Subscription,
    Task, Window, actions, canvas, div, point, prelude::*, px, quad, size,
};
use te_core::chart::{self, Drawn};
use te_core::figure;
use te_core::flow::{self, Flow, Layout, Limit, Next, Remedy, Shape, Side, Style, Trouble};
use te_core::{insert, outline};

use super::Root;
use super::changes::Source;
use super::form::Edits;
use super::popup::{Body, Popup};
use crate::input::{self, Changed, TextInput};
use crate::model::Model;
use crate::theme::{Theme, alpha};
use crate::widgets::{button, glyph, icon, input_box, link, row, segment, segments, tip};

actions!(
    flow,
    [
        Above, Below, MoveUp, MoveDown, Deeper, Shallower, Remove, Terminal, Process, Decision,
        Data, Routine, Goals
    ]
);

const CONTEXT: &str = "Flow";
/// 見た目の、1mm の大きさの上限。
const LARGEST: f32 = 2.5;
const PADDING: f32 = 12.;

pub fn bind_keys(cx: &mut App) {
    // 入力欄より内側で受けると、日本語の変換中のキーを奪う。
    let context = Some("Flow > TextInput");
    cx.bind_keys([
        KeyBinding::new("up", Above, context),
        KeyBinding::new("down", Below, context),
        KeyBinding::new("alt-up", MoveUp, context),
        KeyBinding::new("alt-down", MoveDown, context),
        KeyBinding::new("alt-right", Deeper, context),
        KeyBinding::new("alt-left", Shallower, context),
        KeyBinding::new("alt-delete", Remove, context),
        KeyBinding::new("alt-1", Terminal, context),
        KeyBinding::new("alt-2", Process, context),
        KeyBinding::new("alt-3", Decision, context),
        KeyBinding::new("alt-4", Data, context),
        KeyBinding::new("alt-5", Routine, context),
        KeyBinding::new("alt-n", Goals, context),
    ]);
}

/// 1つの手順の入力欄。
struct Row {
    id: usize,
    text: Entity<TextInput>,
    labels: [Entity<TextInput>; 2],
    _watch: Vec<Subscription>,
}

/// 行き先を選んでいるところ。
struct Choosing {
    branch: usize,
    /// 選びかけの手順。
    at: usize,
}

pub struct Chart {
    model: Entity<Model>,
    /// 開いたときのソース。新しく入れるときは空。
    base: String,
    first: (Flow, Style),
    flow: Flow,
    style: Style,
    /// 2つの図に分ける。
    split: bool,
    rows: Vec<Row>,
    caption: Entity<TextInput>,
    /// 直している図の題。
    title: String,
    selected: usize,
    choosing: Option<Choosing>,
    limit: Limit,
    certain: bool,
    parts: Vec<Flow>,
    remedies: Vec<Remedy>,
    wide: Cell<bool>,
    /// 見た目の送り。
    scroll: ScrollHandle,
    /// 前に見える所まで送った手順。
    followed: Cell<Option<(usize, usize)>>,
    /// 選んでいる手順の、窓の中での場所。
    spot: Rc<Cell<Option<Bounds<Pixels>>>>,
    wait: Option<Task<()>>,
    _watch: Vec<Subscription>,
}

impl EventEmitter<Changed> for Chart {}

/// 選んだ手順が画面の外にあるかもしれない。
pub struct Moved(Bounds<Pixels>);

impl EventEmitter<Moved> for Chart {}

impl Chart {
    fn new(
        model: Entity<Model>,
        (flow, style): (Flow, Style),
        (base, title): (String, String),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let caption = cx.new(|cx| TextInput::new("図の題", cx));
        let watch = vec![
            cx.subscribe(&caption, |this, _, _: &Changed, cx| this.update(cx)),
            cx.observe(&model, |this, _, cx| this.update(cx)),
            cx.on_release(|this, cx| {
                this.model.update(cx, |model, cx| model.stop_typesetting(cx));
            }),
        ];
        let mut chart = Self {
            model,
            base,
            first: (flow.clone(), style),
            flow,
            style,
            split: false,
            rows: Vec::new(),
            caption,
            title,
            // 新しい図では、開始の次から書き始める。
            selected: 0,
            choosing: None,
            limit: Limit { width: 150., height: 200. },
            certain: false,
            parts: Vec::new(),
            remedies: Vec::new(),
            wide: Cell::new(false),
            scroll: ScrollHandle::new(),
            followed: Cell::new(None),
            spot: Rc::default(),
            wait: None,
            _watch: watch,
        };
        chart.selected = usize::from(chart.base.is_empty());
        chart.sync(window, cx);
        chart.update(cx);
        chart.measure(cx);
        chart
    }

    /// 本文の高さを測る。ほかのものを組んでいる間は、終わるのを待つ。
    fn measure(&mut self, cx: &mut Context<Self>) {
        self.wait = Some(cx.spawn(async move |this, cx| {
            loop {
                let done = this.update(cx, |this, cx| {
                    let model = this.model.clone();
                    model.update(cx, |model, cx| model.measure(cx))
                });
                if done.unwrap_or(true) {
                    return;
                }
                cx.background_executor().timer(Duration::from_millis(300)).await;
            }
        }));
    }

    pub(super) fn is_filled(&self, cx: &App) -> bool {
        self.flow != self.first.0
            || self.style != self.first.1
            || self.split
            || !self.caption.read(cx).text().is_empty()
    }

    /// 手順に合わせて、入力欄を足し引きする。
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut old: BTreeMap<usize, Row> =
            std::mem::take(&mut self.rows).into_iter().map(|row| (row.id, row)).collect();
        for step in self.flow.steps.clone() {
            let row = old.remove(&step.id).unwrap_or_else(|| {
                let id = step.id;
                let field = |hint: &'static str,
                             text: &str,
                             window: &mut Window,
                             cx: &mut Context<Self>| {
                    let input = cx.new(|cx| TextInput::new(hint, cx));
                    input.update(cx, |input, cx| input.set_text(text, window, cx));
                    input
                };
                let text = field("手順", &step.text, window, cx);
                let labels = [
                    field("はい", &step.labels[0], window, cx),
                    field("いいえ", &step.labels[1], window, cx),
                ];
                let mut watch = vec![cx.subscribe(&text, move |this, input, _: &Changed, cx| {
                    let text = input.read(cx).text().to_owned();
                    this.set(id, cx, |step| step.text = text);
                })];
                for (branch, input) in labels.iter().enumerate() {
                    watch.push(cx.subscribe(input, move |this, input, _: &Changed, cx| {
                        let text = input.read(cx).text().to_owned();
                        this.set(id, cx, |step| step.labels[branch] = text);
                    }));
                }
                let focus = text.focus_handle(cx);
                watch.push(cx.on_focus_in(&focus, window, move |this, _, cx| {
                    let at = this.flow.steps.iter().position(|step| step.id == id);
                    if let Some(at) = at.filter(|at| *at != this.selected) {
                        this.selected = at;
                        this.choosing = None;
                        this.reveal(cx);
                    }
                }));
                Row { id, text, labels, _watch: watch }
            });
            self.rows.push(row);
        }
    }

    fn set(&mut self, id: usize, cx: &mut Context<Self>, run: impl FnOnce(&mut flow::Step)) {
        if let Some(step) = self.flow.steps.iter_mut().find(|step| step.id == id) {
            run(step);
            self.update(cx);
        }
    }

    /// 図と、はみ出しを調べ直す。
    fn update(&mut self, cx: &mut Context<Self>) {
        let model = self.model.read(cx);
        let Some(project) = &model.project else { return };
        let measured = model.area();
        let area = measured.unwrap_or_else(|| chart::guess(project));
        let caption = self.caption.read(cx).text();
        let caption = if self.base.is_empty() { caption } else { &self.title };
        self.limit = chart::limit(area, caption);
        self.certain = measured.is_some();
        let parts = self.split.then(|| flow::split(&self.flow, self.style, self.limit)).flatten();
        self.split = parts.is_some();
        self.parts = parts.unwrap_or_else(|| vec![self.flow.clone()]);
        let over = self.parts.iter().any(|part| !self.limit.holds(&flow::layout(part, self.style)));
        self.remedies = if over {
            let shrink = model.with_rules(chart::may_shrink).unwrap_or(true);
            flow::remedies(&self.flow, self.limit, shrink, true)
        } else {
            Vec::new()
        };
        cx.emit(Changed);
        cx.notify();
    }

    /// 手順の並びを変えて、`selected` の欄へ移る。
    fn change(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        run: impl FnOnce(&mut Flow, &mut usize),
    ) {
        run(&mut self.flow, &mut self.selected);
        self.selected = self.selected.min(self.flow.steps.len().saturating_sub(1));
        self.choosing = None;
        self.sync(window, cx);
        self.update(cx);
        self.focus_row(window, cx);
    }

    /// 場所は描いた後にわかるので、少し待ってから知らせる。
    fn reveal(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(40)).await;
            let _ = this.update(cx, |this, cx| {
                if let Some(spot) = this.spot.get() {
                    cx.emit(Moved(spot));
                }
            });
        })
        .detach();
    }

    fn focus_row(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(row) = self.rows.get(self.selected) {
            window.focus(&row.text.focus_handle(cx), cx);
            self.reveal(cx);
        }
    }

    pub fn add_row(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.change(window, cx, |flow, at| {
            *at = (*at + 1).min(flow.steps.len());
            // 終わりの後ろではなく、手前に足す。
            if *at == flow.steps.len()
                && flow.steps.last().is_some_and(|step| step.shape == Shape::Terminal)
                && flow.steps.len() > 1
            {
                *at -= 1;
            }
            flow.insert(*at, Shape::Process);
        });
    }

    pub fn set_shape(&mut self, shape: Shape, window: &mut Window, cx: &mut Context<Self>) {
        self.change(window, cx, |flow, at| flow.steps[*at].shape = shape);
    }

    fn remove(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.flow.steps.len() > 1 {
            self.change(window, cx, |flow, at| flow.remove(*at));
        }
    }

    fn shift(&mut self, down: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.change(window, cx, |flow, at| *at = flow.shift(*at, down).unwrap_or(*at));
    }

    pub fn indent(&mut self, more: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.change(window, cx, |flow, at| _ = flow.indent(*at, more));
    }

    /// 行き先の一覧を開く。判断では、押すたびに「いいえ」と「はい」が替わる。
    fn choose(&mut self, branch: Option<usize>, cx: &mut Context<Self>) {
        let two = self.flow.steps[self.selected].shape == Shape::Decision;
        let next = match &self.choosing {
            Some(now) if branch.is_none() => 1 - now.branch,
            _ => branch.unwrap_or(1),
        };
        let branch = if two { next } else { 0 };
        let at = self.flow.target(self.selected, branch);
        let at = at.unwrap_or((self.selected + 1).min(self.flow.steps.len() - 1));
        self.choosing = Some(Choosing { branch, at });
        cx.notify();
    }

    pub fn set_goal(&mut self, branch: usize, to: usize, cx: &mut Context<Self>) {
        let next = if branch == 0 && self.flow.follow(self.selected) == Some(to) {
            Next::Follow
        } else {
            Next::To(self.flow.steps[to].id)
        };
        let step = &mut self.flow.steps[self.selected];
        if branch == 0 {
            step.next = next
        } else {
            step.other = next
        }
        self.choosing = None;
        self.update(cx);
    }

    /// 上下のキー。行き先を選んでいるときは、その中を動く。
    fn step(&mut self, down: bool, window: &mut Window, cx: &mut Context<Self>) {
        let last = self.flow.steps.len() - 1;
        let moved = |at: usize| if down { (at + 1).min(last) } else { at.saturating_sub(1) };
        match &mut self.choosing {
            Some(choosing) => {
                let mut at = moved(choosing.at);
                // 判断の一覧には、自分は出ていない。
                if at == self.selected && self.flow.steps[at].shape == Shape::Decision {
                    at = moved(at);
                }
                if at != self.selected || self.flow.steps[at].shape != Shape::Decision {
                    choosing.at = at;
                }
            }
            None => {
                self.selected = moved(self.selected);
                self.focus_row(window, cx);
            }
        }
        cx.notify();
    }

    fn enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Choosing { branch, at }) = self.choosing {
            self.set_goal(branch, at, cx);
        } else {
            self.add_row(window, cx);
        }
    }

    /// 欄を順に移る。
    fn next_field(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let mut places: Vec<(Option<usize>, FocusHandle)> = Vec::new();
        for (at, row) in self.rows.iter().enumerate() {
            places.push((Some(at), row.text.focus_handle(cx)));
            if at == self.selected && self.flow.steps[at].shape == Shape::Decision {
                places.extend(row.labels.iter().map(|input| (None, input.focus_handle(cx))));
            }
        }
        if self.base.is_empty() {
            places.push((None, self.caption.focus_handle(cx)));
        }
        let now = places.iter().position(|(_, focus)| focus.is_focused(window)).unwrap_or(0);
        let next = if forward { now + 1 } else { now + places.len() - 1 } % places.len();
        if let Some(row) = places[next].0 {
            self.selected = row;
        }
        window.focus(&places[next].1, cx);
        self.reveal(cx);
    }

    pub fn use_remedy(&mut self, label: &str, cx: &mut Context<Self>) {
        let Some(remedy) = self.remedies.iter().find(|remedy| remedy.label == label) else {
            return;
        };
        self.style = remedy.style;
        self.split = remedy.flows.len() > 1;
        self.update(cx);
    }

    fn name(&self, at: usize) -> String {
        let step = &self.flow.steps[at];
        let text = step.text.trim();
        if text.is_empty() { format!("{} 番目の手順", at + 1) } else { text.to_owned() }
    }

    /// 見た目を、上から順に描く。
    fn render_picture(&self, theme: &Theme) -> Div {
        let wide = self.wide.get();
        let room = if wide { 340. } else { 336. };
        let layouts: Vec<(Layout, &Flow)> =
            self.parts.iter().map(|part| (flow::layout(part, self.style), part)).collect();
        let widest = layouts.iter().map(|(layout, _)| layout.size().0).fold(1., f32::max);
        let unit = ((room - PADDING * 2.) / widest).min(LARGEST);
        let pictures = layouts.iter().enumerate().map(|(number, (layout, part))| {
            let here = (self.parts.len() == 1).then_some(self.selected);
            draw(layout, part, unit, self.limit, here, theme)
                .when(number > 0, |d| d.border_t_1().border_color(theme.line).pt(px(PADDING)))
        });
        // 選んでいる手順を、枠の中ほどに出す。
        let now = Some((self.selected, self.flow.steps.len()));
        if self.parts.len() == 1 && self.followed.replace(now) != now {
            let (layout, _) = &layouts[0];
            let block = layout.blocks[self.selected];
            let y = (block.y - layout.bounds.1) * unit * layout.style.scale + PADDING;
            let room = if wide { 480. } else { 260. };
            let most = (layout.size().1 * unit + PADDING * 2. - room).max(0.);
            self.scroll.set_offset(point(px(0.), px(-(y - room / 2.).clamp(0., most))));
        }
        let content = div().flex().flex_col().items_center().gap(px(PADDING)).children(pictures);
        div().when(wide, |d| d.flex_none().w(px(room))).child(
            div()
                .id("flow-picture")
                .max_h(px(if wide { 480. } else { 260. }))
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .p(px(PADDING))
                .rounded(px(10.))
                .bg(theme.ink(0.03))
                .child(content),
        )
    }

    /// はみ出しと、その直し方。
    fn render_excess(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<Div> {
        let changed = self.style != Style::default() || self.split;
        let back = changed.then(|| {
            link("plain", "並べ方を元に戻す", theme).on_click(cx.listener(|this, _, _, cx| {
                this.style = Style::default();
                this.split = false;
                this.update(cx);
            }))
        });
        let size = self.parts.iter().map(|part| flow::layout(part, self.style).size());
        let (width, height) =
            size.fold((0_f32, 0_f32), |all, one| (all.0.max(one.0), all.1.max(one.1)));
        let mut lines = Vec::new();
        for (side, over) in [("下", height - self.limit.height), ("右", width - self.limit.width)]
        {
            if over > 0. {
                let end = if self.certain {
                    "はみ出します"
                } else {
                    "はみ出す可能性があります"
                };
                lines.push(format!("{side}に {} {end}", chart::excess(over)));
            }
        }
        if lines.is_empty() && back.is_none() {
            return None;
        }
        let over = !lines.is_empty();
        let remedies = self.remedies.iter().enumerate().map(|(number, remedy)| {
            let label = remedy.label.clone();
            row(("remedy", number), label.clone(), remedy.risk.clone(), theme)
                .on_click(cx.listener(move |this, _, _, cx| this.use_remedy(&label, cx)))
        });
        Some(
            div()
                .flex()
                .flex_col()
                .children(lines.into_iter().map(|line| {
                    div()
                        .px(px(12.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(icon(glyph::WARNING, 13.).text_color(theme.warning))
                        .child(line)
                }))
                .when(over && !self.remedies.is_empty(), |d| {
                    let title = div().px(px(12.)).pt(px(8.)).font_weight(FontWeight::SEMIBOLD);
                    d.child(title.child("直し方")).children(remedies)
                })
                .children(back.map(|back| div().px(px(12.)).flex().child(back))),
        )
    }

    fn render_row(
        &self,
        at: usize,
        trouble: Option<Trouble>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let (step, row) = (&self.flow.steps[at], &self.rows[at]);
        let on = at == self.selected;
        let two = step.shape == Shape::Decision;
        let goal = |branch: usize| self.flow.target(at, branch).map(|to| self.name(to));
        // 上から順でない行き先は、選んでいない行にも出す。
        let mut notes = Vec::new();
        if !on {
            if two {
                for (branch, label) in step.labels.iter().enumerate() {
                    if let Some(goal) = goal(branch) {
                        notes.push(format!("{label} → {goal}"));
                    }
                }
            } else if matches!(step.next, Next::To(_))
                && let Some(goal) = goal(0)
            {
                notes.push(format!("→ {goal}"));
            }
        }
        let tone = theme.sub;
        let spot = self.spot.clone();
        div()
            .relative()
            .when(on, |d| {
                let known = canvas(move |bounds, _, _| spot.set(Some(bounds)), |_, _, _, _| {});
                d.child(known.absolute().inset_0())
            })
            .flex()
            .flex_col()
            .gap(px(4.))
            .pl(px(20. * step.column as f32))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(sign(step.shape, if on { theme.accent } else { theme.sub }))
                    .child(input_box(&row.text, theme, cx).when(on, |d| {
                        d.border_1().border_color(alpha(theme.accent, 0.6)).px(px(9.))
                    })),
            )
            .children((!notes.is_empty()).then(|| {
                div()
                    .pl(px(36.))
                    .truncate()
                    .text_size(px(12.))
                    .text_color(tone)
                    .child(notes.join("　"))
            }))
            .children(trouble.map(|trouble| {
                div()
                    .pl(px(36.))
                    .text_size(px(12.))
                    .text_color(theme.danger)
                    .child(trouble.message())
            }))
            .when(on, |d| d.child(self.render_detail(at, theme, cx)))
    }

    /// 選んでいる手順の、形と行き先と並べ替え。
    fn render_detail(&self, at: usize, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let step = &self.flow.steps[at];
        let two = step.shape == Shape::Decision;
        let chosen = Shape::CHOICES.iter().position(|(shape, _)| *shape == step.shape);
        let shapes: Vec<_> = Shape::CHOICES
            .into_iter()
            .enumerate()
            .map(|(number, (shape, name))| {
                segment(("flow-shape", number), name, step.shape == shape, theme)
                    .px(px(8.))
                    .tooltip(tip(format!("Alt+{}", number + 1), *theme))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.set_shape(shape, window, cx);
                    }))
            })
            .collect();
        let ends = self.flow.target(at, 0).is_none()
            && at > 0
            && matches!(step.shape, Shape::Terminal | Shape::Connector);
        let goal = |branch: usize, cx: &mut Context<Self>| {
            let to = self.flow.target(at, branch);
            let label = to.map_or("行き先を選ぶ".to_owned(), |to| self.name(to));
            let open = self.choosing.as_ref().is_some_and(|c| c.branch == branch);
            button(("goal", branch), label, open, theme)
                .max_w(px(190.))
                .overflow_hidden()
                .tooltip(tip("Alt+N", *theme))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if open {
                        this.choosing = None;
                        cx.notify();
                    } else {
                        this.choose(Some(branch), cx);
                    }
                }))
        };
        let goals: Vec<Div> = if ends {
            Vec::new()
        } else if two {
            let labels = &self.rows[at].labels;
            (0..2)
                .map(|branch| {
                    let label = input_box(&labels[branch], theme, cx).flex_none().w(px(84.));
                    div().flex().items_center().gap(px(8.)).child(label).child(goal(branch, cx))
                })
                .collect()
        } else {
            vec![div().flex().items_center().gap(px(8.)).child("次").child(goal(0, cx))]
        };
        let action = |id: &'static str, label: &'static str, key: &'static str, on: bool| {
            on.then(|| button(id, label, false, theme).px(px(10.)).tooltip(tip(key, *theme)))
        };
        let last = self.flow.steps.len() - 1;
        let deeper = at > 0
            && step.column < flow::COLUMNS - 1
            && self.flow.steps[at - 1].column >= step.column;
        let hover = theme.ink(0.06);
        let list = self.choosing.as_ref().map(|choosing| {
            let branch = choosing.branch;
            let choices = (0..self.flow.steps.len()).filter(|to| *to != at || !two).map(|to| {
                let on = to == choosing.at;
                div()
                    .id(("choice", to))
                    .role(Role::RadioButton)
                    .aria_label(self.name(to))
                    .aria_selected(on)
                    .h(px(28.))
                    .px(px(10.))
                    .rounded(px(7.))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .when(on, |d| d.bg(alpha(theme.accent, 0.18)))
                    .when(!on, |d| d.hover(move |style| style.bg(hover)))
                    .child(div().min_w_0().truncate().child(self.name(to)))
                    .on_click(cx.listener(move |this, _, _, cx| this.set_goal(branch, to, cx)))
            });
            let choices: Vec<_> = choices.collect();
            div()
                .id("choices")
                .max_h(px(180.))
                .overflow_y_scroll()
                .p(px(4.))
                .rounded(px(9.))
                .bg(theme.ink(0.04))
                .children(choices)
        });
        div()
            .pl(px(36.))
            .pb(px(6.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(segments("flow-shapes", theme, chosen, shapes))
            .children(goals)
            .children(list)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(6.))
                    .children(action("row-up", "上へ", "Alt+↑", at > 0).map(|d| {
                        d.on_click(cx.listener(|this, _, window, cx| this.shift(false, window, cx)))
                    }))
                    .children(action("row-down", "下へ", "Alt+↓", at < last).map(|d| {
                        d.on_click(cx.listener(|this, _, window, cx| this.shift(true, window, cx)))
                    }))
                    .children(action("row-in", "右の列へ", "Alt+→", deeper).map(|d| {
                        d.on_click(cx.listener(|this, _, window, cx| this.indent(true, window, cx)))
                    }))
                    .children(action("row-out", "左の列へ", "Alt+←", step.column > 0).map(|d| {
                        d.on_click(cx.listener(|this, _, window, cx| {
                            this.indent(false, window, cx);
                        }))
                    }))
                    .children(action("row-remove", "削除", "Alt+Delete", last > 0).map(|d| {
                        d.on_click(cx.listener(|this, _, window, cx| this.remove(window, cx)))
                    })),
            )
    }
}

/// 形だけの小さな絵。
fn sign(shape: Shape, color: Rgba) -> Div {
    div().flex_none().w(px(28.)).h(px(18.)).child(
        canvas(
            |_, _, _| {},
            move |bounds, (), window, _| {
                let inside = Bounds::new(
                    bounds.origin + point(px(1.), px(1.)),
                    size(bounds.size.width - px(2.), bounds.size.height - px(2.)),
                );
                outline_of(shape, inside, color, gpui::rgba(0), 1.3, window);
            },
        )
        .size_full(),
    )
}

/// 手順の形を描く。
fn outline_of(
    shape: Shape,
    bounds: Bounds<Pixels>,
    color: Rgba,
    fill: Rgba,
    thick: f32,
    window: &mut Window,
) {
    let (left, top, right, bottom) = (bounds.left(), bounds.top(), bounds.right(), bounds.bottom());
    let middle = bounds.center();
    let slant = bounds.size.height * 0.364;
    let corners = match shape {
        Shape::Decision => vec![
            point(middle.x, top),
            point(right, middle.y),
            point(middle.x, bottom),
            point(left, middle.y),
        ],
        Shape::Data => vec![
            point(left + slant, top),
            point(right, top),
            point(right - slant, bottom),
            point(left, bottom),
        ],
        _ => Vec::new(),
    };
    if corners.is_empty() {
        let round = match shape {
            Shape::Terminal | Shape::Connector => bounds.size.height / 2.,
            _ => px(0.),
        };
        let style = gpui::BorderStyle::Solid;
        window.paint_quad(quad(bounds, round, fill, px(thick), color, style));
        if shape == Shape::Routine {
            let inset = (bounds.size.width * 0.04).max(px(3.));
            for x in [left + inset, right - inset] {
                line(&[point(x, top), point(x, bottom)], color, thick, window);
            }
        }
        return;
    }
    let mut path = PathBuilder::fill();
    path.add_polygon(&corners, true);
    if let Ok(path) = path.build() {
        window.paint_path(path, fill);
    }
    let mut path = PathBuilder::stroke(px(thick));
    path.add_polygon(&corners, true);
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

fn line(points: &[gpui::Point<Pixels>], color: Rgba, thick: f32, window: &mut Window) {
    let mut path = PathBuilder::stroke(px(thick));
    path.add_polygon(points, false);
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

/// 位置を決めた図を描く。`unit` は紙の 1mm の大きさ。
fn draw(
    layout: &Layout,
    flow: &Flow,
    unit: f32,
    limit: Limit,
    selected: Option<usize>,
    theme: &Theme,
) -> Div {
    let (width, height) = layout.size();
    let (left, top, ..) = layout.bounds;
    let zoom = unit * layout.style.scale;
    let place = move |x: f32, y: f32| (px((x - left) * zoom), px((y - top) * zoom));
    let letters = px((flow::FONT * 0.3528 * zoom).max(5.));
    let (ink, accent, fill) = (theme.text, theme.accent, theme.card);
    let shapes: Vec<_> =
        flow.steps.iter().zip(&layout.blocks).map(|(step, block)| (step.shape, *block)).collect();
    let routes: Vec<_> = layout.routes.iter().map(|route| route.points.clone()).collect();
    let texts = flow.steps.iter().zip(&layout.blocks).map(|(step, block)| {
        let inner = flow::inner(step.shape);
        let (x, y) = place(block.x - inner / 2., block.y - block.size.height / 2.);
        div()
            .absolute()
            .left(x)
            .top(y)
            .w(px(inner * zoom))
            .h(px(block.size.height * zoom))
            .flex()
            .items_center()
            .justify_center()
            .text_center()
            .text_size(letters)
            .line_height(letters * 1.3)
            .child(div().max_w_full().child(step.text.replace('$', "")))
    });
    let labels = layout.routes.iter().filter_map(|route| {
        let text = flow.steps[route.arrow.from].labels[route.arrow.branch?].clone();
        let (x, y) = place(route.points[0].0, route.points[0].1);
        let below = flow::place_of(route).starts_with("below");
        let y = if below { y + px(1.) } else { y - letters * 1.3 };
        let label = div().absolute().top(y).text_size(letters).line_height(letters * 1.3);
        let whole = px(width * unit);
        Some(match route.side {
            Side::West => label.right(whole - x + px(2.)).child(text),
            _ => label.left(x + px(2.)).child(text),
        })
    });
    let texts: Vec<AnyElement> = texts.chain(labels).map(IntoElement::into_any_element).collect();
    let warning = theme.danger;
    div()
        .relative()
        .flex_none()
        .w(px(width * unit))
        .h(px(height * unit))
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, (), window, _| {
                    let at = |x: f32, y: f32| {
                        let (x, y) = place(x, y);
                        bounds.origin + point(x, y)
                    };
                    for points in &routes {
                        let points: Vec<_> = points.iter().map(|(x, y)| at(*x, *y)).collect();
                        line(&points, ink, 1., window);
                        let tip = points[points.len() - 1];
                        let (w, h) = (px((0.8 * zoom).max(2.)), px((1.8 * zoom).max(4.)));
                        let mut path = PathBuilder::fill();
                        let ends = [tip, tip + point(-w, -h), tip + point(w, -h)];
                        path.add_polygon(&ends, true);
                        if let Ok(path) = path.build() {
                            window.paint_path(path, ink);
                        }
                    }
                    for (number, (shape, block)) in shapes.iter().enumerate() {
                        let (w, h) = (block.size.width, block.size.height);
                        let origin = at(block.x - w / 2., block.y - h / 2.);
                        let box_ = Bounds::new(origin, size(px(w * zoom), px(h * zoom)));
                        let on = selected == Some(number);
                        let (color, thick) = if on { (accent, 1.8) } else { (ink, 1.) };
                        outline_of(*shape, box_, color, fill, thick, window);
                    }
                },
            )
            .absolute()
            .inset_0(),
        )
        .children(texts)
        .when(height > limit.height, |d| {
            // ここから下が、ページに入らない。
            d.child(
                div()
                    .absolute()
                    .left(px(-PADDING))
                    .right(px(-PADDING))
                    .top(px(limit.height * unit))
                    .bottom(px(-PADDING))
                    .border_t_1()
                    .border_dashed()
                    .border_color(warning)
                    .bg(alpha(warning, 0.07)),
            )
        })
}

impl Focusable for Chart {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.rows
            .get(self.selected)
            .map_or_else(|| self.caption.focus_handle(cx), |row| row.text.focus_handle(cx))
    }
}

impl Render for Chart {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::current(&self.model.read(cx).settings, window.appearance());
        let troubles = self.flow.troubles();
        let rows: Vec<Div> = (0..self.rows.len())
            .map(|at| self.render_row(at, troubles.get(&at).copied(), &theme, cx))
            .collect();
        let wide = self.wide.get();
        let new = self.base.is_empty();
        let list = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .children(rows)
            .child(
                div().pl(px(36.)).flex().child(
                    link("add-row", "手順を追加", &theme)
                        .on_click(cx.listener(|this, _, window, cx| this.add_row(window, cx))),
                ),
            )
            .when(new, |d| {
                d.child(
                    div()
                        .pt(px(4.))
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .child(div().flex_none().w(px(28.)).child("題"))
                        .child(input_box(&self.caption, &theme, cx)),
                )
            });
        let picture = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(self.render_picture(&theme))
            .children(self.render_excess(&theme, cx));
        macro_rules! on {
            ($element:expr, $($action:ident => |$this:ident, $window:ident, $cx:ident| $body:expr),+ $(,)?) => {
                $element$(.on_action(cx.listener(|$this, _: &$action, $window, $cx| $body)))+
            };
        }
        on!(div(),
            Above => |this, window, cx| this.step(false, window, cx),
            Below => |this, window, cx| this.step(true, window, cx),
            MoveUp => |this, window, cx| this.shift(false, window, cx),
            MoveDown => |this, window, cx| this.shift(true, window, cx),
            Deeper => |this, window, cx| this.indent(true, window, cx),
            Shallower => |this, window, cx| this.indent(false, window, cx),
            Remove => |this, window, cx| this.remove(window, cx),
            Terminal => |this, window, cx| this.set_shape(Shape::Terminal, window, cx),
            Process => |this, window, cx| this.set_shape(Shape::Process, window, cx),
            Decision => |this, window, cx| this.set_shape(Shape::Decision, window, cx),
            Data => |this, window, cx| this.set_shape(Shape::Data, window, cx),
            Routine => |this, window, cx| this.set_shape(Shape::Routine, window, cx),
            Goals => |this, _window, cx| this.choose(None, cx),
        )
        .key_context(CONTEXT)
        .on_action(cx.listener(|this, _: &input::Enter, window, cx| this.enter(window, cx)))
        .on_action(cx.listener(|this, _: &input::Next, window, cx| {
            this.next_field(true, window, cx);
        }))
        .on_action(cx.listener(|this, _: &input::Previous, window, cx| {
            this.next_field(false, window, cx);
        }))
        .when(self.choosing.is_some(), |d| {
            d.on_action(cx.listener(|this, _: &super::Cancel, _, cx| {
                this.choosing = None;
                cx.notify();
            }))
        })
        .flex()
        .gap(px(14.))
        .when(!wide, |d| d.flex_col())
        .child(picture)
        .child(list.when(wide, |d| d.flex_1().min_w_0()))
    }
}

impl Root {
    /// フローチャートを入れる。カーソルがこの画面で作った図にあれば、それを直す。
    pub fn show_flow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.model.update(cx, |model, _| model.check());
        let model = self.model.read(cx);
        let Some(project) = &model.project else { return };
        let (Some(document), Some(index)) =
            (project.document(&model.current), project.index(&model.current))
        else {
            return;
        };
        let text = document.text();
        // 使えないとわかっていれば、書き始める前に伝える。
        let usable = model.with_rules(|rules| chart::load(rules, &mut Edits::new()));
        let opened = match chart::at(text, &index, model.cursor) {
            _ if matches!(usable, Some(Err(_))) => Err(usable.and_then(Result::err)),
            Some(span) => match flow::read(&text[span.clone()]) {
                Ok(found) => Ok((
                    (found.flow, found.style),
                    (text[span.clone()].to_owned(), chart::caption_of(text, &index, &span)),
                    Some((model.current.clone(), span)),
                )),
                Err(message) => Err(Some(message.to_owned())),
            },
            None => Ok(((Flow::new(), Style::default()), (String::new(), String::new()), None)),
        };
        let (flow, source, target) = match opened {
            Ok(opened) => opened,
            Err(message) => {
                let message = message.unwrap_or_default();
                return self.model.update(cx, |model, cx| model.say(message, cx));
            }
        };
        let model = self.model.clone();
        let chart = cx.new(|cx| Chart::new(model, flow, source, window, cx));
        // 直したら、知らせを消す。
        cx.subscribe(&chart, |this, chart, _: &Changed, cx| {
            let same = |popup: &&mut Popup| matches!(&popup.body, Body::Flow(c) if *c == chart);
            if let Some(popup) = this.popups.iter_mut().find(same)
                && popup.refused.is_none()
                && popup.message.take().is_some()
            {
                cx.notify();
            }
        })
        .detach();
        cx.subscribe(&chart, |this, _, Moved(spot), cx| {
            let view = this.column.bounds();
            let offset = this.column.offset();
            let edge = px(12.);
            // 下が切れていれば上げる。ただし、上は隠さない。
            let low = (spot.bottom() + edge - view.bottom()).max(px(0.));
            let by = low.min(spot.top() - edge - view.top());
            if by != px(0.) && (low > px(0.) || spot.top() < view.top()) {
                this.column.set_offset(point(offset.x, (offset.y - by).min(px(0.))));
                cx.notify();
            }
        })
        .detach();
        self.open_popup(Body::Flow(chart), target, cx);
    }

    pub fn chart(&self) -> Option<Entity<Chart>> {
        match &self.active()?.body {
            Body::Flow(chart) => Some(chart.clone()),
            _ => None,
        }
    }

    pub fn confirm_flow(&mut self, cx: &mut Context<Self>) {
        let Some(chart) = self.chart() else { return };
        let unset = chart.read(cx).flow.troubles().into_iter().find(|(_, t)| *t == Trouble::Unset);
        if let Some((at, trouble)) = unset {
            // 行き先を決めていない判断へ移り、一覧を開く。
            chart.update(cx, |chart, cx| {
                chart.selected = at;
                chart.choose(Some(1), cx);
            });
            self.refocus = Some(chart.focus_handle(cx));
            if let Some(popup) = self.active_mut() {
                popup.message = Some(trouble.message().into());
            }
            return cx.notify();
        }
        self.propose(Source::Body, cx);
    }

    pub(super) fn flow_edits(
        &self,
        popup: &Popup,
        chart: &Chart,
        cx: &App,
    ) -> Result<Edits, String> {
        let model = self.model.read(cx);
        let project = model.project.as_ref().ok_or("文書がありません")?;
        let remedy = Remedy {
            label: String::new(),
            risk: String::new(),
            style: chart.style,
            flows: chart.parts.clone(),
        };
        if !chart::is_whole(&chart.flow, &remedy) {
            return Err("この並べ方では、手順か矢印が失われます".into());
        }
        let drawn = Drawn { flows: &chart.parts, style: chart.style };
        let mut packages = None;
        let (file, new) = if popup.pin.is_some() {
            let (file, span) = self.target_of(popup, cx).ok_or("対象がソースからなくなりました")?;
            let document = project.document(&file).ok_or("文書がありません")?;
            if document.text()[span.clone()] != chart.base {
                return Err("この図のソースが変わりました。閉じて、もう一度開いてください".into());
            }
            let new = chart::replace(project, &file, &span, &drawn)?;
            if new.is_empty() {
                return Err("変えるところはありません".into());
            }
            (file, new)
        } else {
            let file = model.current.clone();
            let (document, index) =
                project.document(&file).zip(project.index(&file)).ok_or("文書がありません")?;
            let caption = chart.caption.read(cx).text().trim().to_owned();
            outline::check_text(&caption)?;
            insert::check(document, &index, model.cursor, insert::Shape::Block)?;
            let known = figure::placements(&model.profile, &model.facts);
            let (option, package) = known.into_values().next().unwrap_or_default();
            packages = package;
            let text = model.with_rules(|rules| {
                chart::create(rules, &drawn, &caption, &option, document.newline())
            });
            let text = text.ok_or("文書がありません")?;
            (file, vec![insert::block(document, model.cursor, &text)])
        };
        let mut edits = Edits::from([(file, new)]);
        if let Some(package) = packages
            && model.with_rules(|rules| rules.add_package(&mut edits, &package)) != Some(true)
        {
            return Err(format!("最初に読むファイルに {package} を足せません"));
        }
        model.with_rules(|rules| chart::load(rules, &mut edits)).ok_or("文書がありません")??;
        Ok(edits)
    }

    pub(super) fn render_flow(
        &self,
        popup: &Popup,
        chart: &Entity<Chart>,
        cx: &mut Context<Self>,
    ) -> Div {
        chart.read(cx).wide.set(popup.wide);
        let confirm: Stateful<Div> = button("confirm", "変更を確認", false, &self.theme)
            .tooltip(tip("Ctrl+Enter", self.theme));
        div().flex().flex_col().gap(px(12.)).child(div().px(px(6.)).child(chart.clone())).child(
            self.footer(popup)
                .child(confirm.on_click(Self::act(popup, cx, |this, _, cx| this.confirm_flow(cx)))),
        )
    }
}

/// 通し確認用。
#[doc(hidden)]
impl Chart {
    pub fn flow(&self) -> &Flow {
        &self.flow
    }

    pub fn remedies(&self) -> Vec<String> {
        self.remedies.iter().map(|remedy| remedy.label.clone()).collect()
    }

    pub fn is_measured(&self) -> bool {
        self.certain
    }
}
