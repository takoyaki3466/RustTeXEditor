//! 入力の候補。カーソルの下に出し、選んだものをソースに入れる。

use std::time::Duration;

use gpui::{
    Anchor, AnyElement, Context, MouseButton, Role, Task, Window, anchored, deferred, div,
    prelude::*, px,
};
use te_core::complete::{self, Completion, Usage};
use te_core::index::Span;

use crate::build::beside;
use crate::editor::{Editor, FONT};
use crate::glass::surface;
use crate::theme::Theme;
use crate::widgets::source;

/// 一度に見せる数。
const SHOWN: usize = 8;
/// 字を描いてから候補を集める。続けて打つ間は集めない。
const WAIT: Duration = Duration::from_millis(40);

#[derive(Default)]
pub struct Completing {
    list: Option<List>,
    /// 集め直す予定。
    waiting: Option<Task<()>>,
    stops: Option<Stops>,
}

struct List {
    found: Completion,
    chosen: usize,
    /// 上下の矢印で選んだか。
    moved: bool,
    /// 見せている最初の番号。
    first: usize,
    usage: Usage,
}

/// Tab で進む、残りの引数。どれも本文の変更に合わせて追う。
struct Stops {
    file: String,
    /// 入れた全体。ここを離れたら終わる。
    whole: u64,
    rest: Vec<u64>,
}

impl Completing {
    pub fn is_open(&self) -> bool {
        self.list.is_some()
    }
}

impl Editor {
    /// 出していれば閉じて、真を返す。
    pub(crate) fn close_list(&mut self, cx: &mut Context<Self>) -> bool {
        self.completing.waiting = None;
        let open = self.completing.list.take().is_some();
        if open {
            cx.notify();
        }
        open
    }

    /// 打った後に候補を集める。`want` でなければ閉じる。
    pub(crate) fn suggest_later(&mut self, want: bool, window: &Window, cx: &mut Context<Self>) {
        let at = self.cursor();
        let forced = self.completing.is_open();
        let wanted = self.document(cx).is_some_and(|d| complete::is_wanted(d, at, forced));
        if !want || !wanted {
            self.close_list(cx);
            return;
        }
        self.completing.waiting = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(WAIT).await;
            let _ = this.update_in(cx, |this, window, cx| this.suggest(forced, window, cx));
        }));
    }

    /// いまの場所の候補を出す。
    pub(crate) fn suggest(&mut self, forced: bool, _: &mut Window, cx: &mut Context<Self>) {
        self.completing.waiting = None;
        let selection = self.selection();
        let usage = self.completing.list.take().map(|list| list.usage);
        let model = self.model.read(cx);
        let found = model.project.as_ref().filter(|_| selection.is_empty()).and_then(|project| {
            let usage = usage.unwrap_or_else(|| Usage::of(project));
            let numbers = model.numbers();
            let found = model.with_rules(|rules| {
                complete::complete(rules, &model.current, selection.end, forced, &usage, &numbers)
            });
            found.flatten().map(|found| (found, usage))
        });
        self.completing.list =
            found.map(|(found, usage)| List { found, chosen: 0, moved: false, first: 0, usage });
        cx.notify();
    }

    /// 選ぶものを上下に動かす。端では反対の端へ移る。
    pub(crate) fn move_choice(&mut self, by: isize, cx: &mut Context<Self>) -> bool {
        let Some(list) = &mut self.completing.list else { return false };
        let count = list.found.items.len();
        list.chosen = (list.chosen as isize + by).rem_euclid(count as isize) as usize;
        list.moved = true;
        list.first = list.first.clamp(list.chosen.saturating_sub(SHOWN - 1), list.chosen);
        cx.notify();
        true
    }

    /// 選んでいる候補を入れる。`always` でなければ、もう全部打ってあるときは入れずに閉じる。
    pub(crate) fn take_candidate(
        &mut self,
        always: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.completing.waiting.is_some() && (always || self.completing.is_open()) {
            // 最後に打った文字が、まだ候補に入っていない。
            self.suggest(true, window, cx);
        }
        let Some(list) = &self.completing.list else { return false };
        let done = list.found.items[list.chosen].name == list.found.typed;
        if done && !always && !list.moved {
            self.close_list(cx);
            return false;
        }
        self.enter_candidate(list.chosen, window, cx);
        true
    }

    fn enter_candidate(&mut self, number: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut list) = self.completing.list.take() else { return };
        self.completing.waiting = None;
        let item = list.found.items.swap_remove(number);
        let range = list.found.range;
        let Some(document) = self.document(cx) else { return };
        let line = document.line(document.line_of(range.start));
        let indent = &line[..line.len() - line.trim_start_matches([' ', '\t']).len()];
        let (text, stops) = complete::place(&item.insert, indent, document.newline());
        let start = range.start;
        self.replace(range, &text, false, window, cx);
        let Some((first, rest)) = stops.split_first() else { return };
        self.keep_stops(start..start + text.len(), rest, cx);
        self.go(start + first, false, window, cx);
        self.suggest_argument(window, cx);
    }

    /// 引数に入ったら、名前の候補をすぐに出す。
    fn suggest_argument(&mut self, window: &Window, cx: &mut Context<Self>) {
        let auto = self.model.read(cx).settings.complete;
        self.suggest_later(auto, window, cx);
    }

    /// Tab で進む場所を覚える。前の残りは、その後に続ける。
    fn keep_stops(&mut self, whole: Span, stops: &[usize], cx: &mut Context<Self>) {
        let before = self.current_stops(whole.start, cx);
        self.model.update(cx, |model, _| {
            let file = model.current.clone();
            let Some(document) = model.project.as_mut().and_then(|p| p.document_mut(&file)) else {
                return;
            };
            let mut rest: Vec<u64> = stops
                .iter()
                .map(|stop| document.pin(whole.start + stop..whole.start + stop))
                .collect();
            let whole = match before {
                Some(before) => {
                    rest.extend(before.rest);
                    before.whole
                }
                None => document.pin(whole),
            };
            self.completing.stops = Some(Stops { file, whole, rest });
        });
    }

    /// 残りの引数を取り出す。`at` が入れた所の外なら、忘れる。
    fn current_stops(&mut self, at: usize, cx: &mut Context<Self>) -> Option<Stops> {
        let stops = self.completing.stops.take()?;
        self.model.update(cx, |model, _| {
            let current = model.current == stops.file;
            let document = model.project.as_mut()?.document_mut(&stops.file)?;
            let whole = document.pinned(stops.whole);
            if current && whole.is_some_and(|whole| whole.start <= at && at <= whole.end) {
                return Some(stops);
            }
            for pin in stops.rest.into_iter().chain([stops.whole]) {
                document.unpin(pin);
            }
            None
        })
    }

    /// 次の引数へ移る。なければ偽を返す。
    pub(crate) fn next_stop(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let at = self.cursor();
        let Some(mut stops) = self.current_stops(at, cx) else { return false };
        let next = self.model.update(cx, |model, _| {
            let document = model.project.as_mut()?.document_mut(&stops.file)?;
            let mut next = None;
            while next.is_none() && !stops.rest.is_empty() {
                let pin = stops.rest.remove(0);
                next = document.pinned(pin).map(|range| range.start).filter(|to| *to > at);
                document.unpin(pin);
            }
            if stops.rest.is_empty() {
                document.unpin(stops.whole);
            }
            next
        });
        if !stops.rest.is_empty() {
            self.completing.stops = Some(stops);
        }
        let Some(next) = next else { return false };
        self.go(next, false, window, cx);
        self.suggest_argument(window, cx);
        true
    }

    /// 出している候補の名前と、選んでいる番号。
    fn candidates(&self) -> Option<(Vec<String>, usize)> {
        let list = self.completing.list.as_ref()?;
        Some((list.found.items.iter().map(|item| item.name.clone()).collect(), list.chosen))
    }

    pub(crate) fn render_list(
        &self,
        theme: Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let list = self.completing.list.as_ref().filter(|_| self.focus.is_focused(window))?;
        let target = self.spot(list.found.range.start, cx)?;
        let shown = list.found.items.iter().enumerate().skip(list.first).take(SHOWN);
        let rows = shown.map(|(number, item)| {
            let chosen = number == list.chosen;
            let hover = theme.ink(0.05);
            let needed = item.package.as_ref().map(|name| format!("{name} が必要"));
            div()
                .id(("candidate", number))
                .role(Role::ListBoxOption)
                .aria_label(item.name.clone())
                .aria_selected(chosen)
                .h(px(28.))
                .flex_none()
                .px(px(10.))
                .rounded(px(8.))
                .flex()
                .items_center()
                .gap(px(14.))
                .cursor_pointer()
                .when(chosen, |d| d.bg(theme.ink(0.10)))
                .when(!chosen, |d| d.hover(move |style| style.bg(hover)))
                .child(
                    div()
                        .flex_none()
                        .max_w(px(200.))
                        .truncate()
                        .font_family(FONT)
                        .child(source(item.name.clone())),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.))
                        .text_color(theme.sub)
                        .child(source(item.detail.clone())),
                )
                .children(needed.map(|needed| {
                    div().flex_none().text_size(px(12.)).text_color(theme.sub).child(needed)
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        window.prevent_default();
                        this.enter_candidate(number, window, cx);
                    }),
                )
        });
        let panel = div()
            .relative()
            .w(px(420.))
            .occlude()
            .text_color(theme.text)
            .text_size(px(13.5))
            .child(surface(&theme, true, 14.))
            .child(
                div()
                    .id("candidates")
                    .role(Role::ListBox)
                    .aria_label("入力の候補")
                    .relative()
                    .p(px(6.))
                    .flex()
                    .flex_col()
                    .children(rows),
            );
        let place = anchored()
            .anchor(Anchor::TopLeft)
            .attach(target, Anchor::BottomLeft)
            .snap_to_window_with_margin(px(8.))
            .child(panel);
        Some(deferred(place).with_priority(1).into_any_element())
    }
}

/// 通し確認用。
#[doc(hidden)]
impl super::Root {
    pub fn focus_source(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = self.editor.read(cx).focus.clone();
        window.focus(&focus, cx);
    }

    pub fn candidates(&self, cx: &gpui::App) -> Option<(Vec<String>, usize)> {
        self.editor.read(cx).candidates()
    }
}

impl crate::model::Model {
    /// 前に組んだときの、ラベルの番号。
    fn numbers(&self) -> std::collections::BTreeMap<String, String> {
        let (Some(project), Some(built)) = (&self.project, &self.built) else {
            return Default::default();
        };
        let root = project.root().unwrap_or_default();
        let name = root.rsplit('/').next().unwrap_or(root).trim_end_matches(".tex");
        let path = beside(&built.folder, Some(root)).join(format!("{name}.aux"));
        let aux = std::fs::read(path).unwrap_or_default();
        complete::numbers(&String::from_utf8_lossy(&aux))
    }
}
