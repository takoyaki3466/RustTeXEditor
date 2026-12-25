//! PDF の上に縦に積むポップアップ。編集、問題、検索、設定などを、すべて同じ部品で出す。

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    AnimationExt as _, AnyElement, App, Context, Div, Entity, ExternalPaths, FocusHandle,
    Focusable, FontWeight, Pixels, Role, Size, Window, div, point, prelude::*, px,
};
use te_core::diagnostics::Diagnostic;

use super::changes::{Proposal, Source, Stamp};
use super::compare::Compare;
use super::flow::Chart;
use super::form::Form;
use super::formula::Board;
use super::grid::Grid;
use super::templates::Detail;
use super::versions::Versions;
use super::works::Works;
use super::{BAR, EDGE, HEADER, PAGE, Root, SIDEBAR};
use crate::widgets::{glyph, icon, link, motion, tip};

/// 閉じるときの動きの長さ（ミリ秒）。
const LEAVE: u64 = 220;

pub(super) type Sizes = Rc<RefCell<Vec<(usize, Size<Pixels>)>>>;

/// 閉じている途中のもの。中身はなく、面だけが残る。
pub(super) struct Leaving {
    id: usize,
    at: usize,
    size: Size<Pixels>,
}

const NARROW: f32 = 380.;
const WIDE: f32 = 760.;
/// ポップアップの間。
const GAP: f32 = 10.;

/// ポップアップの中身。
pub(super) enum Body {
    Problems,
    Problem(Diagnostic),
    Form(Form),
    Grid(Grid),
    Formula(Entity<Board>),
    Flow(Entity<Chart>),
    /// 表の幅を収める直し方。
    Width,
    Search,
    /// 参考文献の一覧。
    Works(Works),
    /// PDF の比較。
    Compare(Compare),
    Templates,
    Template(Detail),
    /// テンプレートの、2つの版の違い。
    Versions(Versions),
    /// 共通の決まりを取り出すテンプレートを選ぶ。
    Common(BTreeSet<String>),
    Options,
    Encodings,
    /// TeX の記録。行があれば、その行を開く。
    Log(Option<usize>),
    /// 変更の確認だけを出すもの。
    Changes,
}

pub(super) struct Popup {
    pub(super) id: usize,
    pub(super) body: Body,
    /// ソースの中の対象。ファイルと、追っている範囲の番号。
    pub(super) pin: Option<(String, u64)>,
    /// 中身の代わりに出している差分。
    pub(super) proposal: Option<Proposal>,
    /// 操作できなかった理由。
    pub(super) message: Option<String>,
    /// 断ったときの操作と、そのときの本文とカーソル。動いたら `message` を見直す。
    pub(super) refused: Option<(Source, Stamp)>,
    pub(super) folded: bool,
    pub(super) wide: bool,
    /// 図解を再生した回数。
    pub(super) plays: usize,
    /// 長い一覧を、どこまで出すか。
    pub(super) limit: usize,
}

impl Body {
    /// 画面の名前。
    fn name(&self) -> &'static str {
        match self {
            Self::Problems => "problems",
            Self::Problem(_) => "problem",
            Self::Form(_) => "form",
            Self::Grid(_) => "grid",
            Self::Formula(_) => "formula",
            Self::Flow(_) => "flow",
            Self::Width => "width",
            Self::Search => "search",
            Self::Works(_) => "works",
            Self::Compare(_) => "compare",
            Self::Templates => "templates",
            Self::Template(_) => "template",
            Self::Versions(_) => "versions",
            Self::Common(_) => "common",
            Self::Options => "options",
            Self::Encodings => "encodings",
            Self::Log(_) => "log",
            Self::Changes => "changes",
        }
    }

    /// 起動したときに、また出せるもの。
    fn is_kept(&self) -> bool {
        matches!(self, Self::Problems | Self::Search | Self::Templates | Self::Options)
    }

    fn can_widen(&self) -> bool {
        matches!(
            self,
            Self::Grid(_)
                | Self::Formula(_)
                | Self::Flow(_)
                | Self::Templates
                | Self::Template(_)
                | Self::Compare(_)
                | Self::Versions(_)
        )
    }

    /// 対象の場所を除いて、同じものか。
    fn is_same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Problem(a), Self::Problem(b)) => {
                (&a.rule, &a.message, &a.file, a.line) == (&b.rule, &b.message, &b.file, b.line)
            }
            (Self::Form(a), Self::Form(b)) => a.task == b.task,
            (Self::Template(a), Self::Template(b)) => a.key() == b.key(),
            (Self::Versions(a), Self::Versions(b)) => a.is_same(b),
            (Self::Changes, _) => false,
            _ => std::mem::discriminant(self) == std::mem::discriminant(other),
        }
    }
}

impl Root {
    // ---- 開閉 ----

    /// 新しいものを一番上に出す。同じ対象のものがあれば、それを上へ移す。
    pub(super) fn open_popup(
        &mut self,
        body: Body,
        target: Option<(String, Range<usize>)>,
        cx: &mut Context<Self>,
    ) -> usize {
        let known = self
            .popups
            .iter()
            .position(|popup| popup.body.is_same(&body) && self.target_of(popup, cx) == target);
        let popup = match known {
            Some(at) => {
                let mut popup = self.popups.remove(at);
                popup.folded = false;
                if matches!(body, Body::Log(_) | Body::Versions(_)) {
                    (popup.body, popup.limit) = (body, PAGE);
                }
                popup
            }
            None => {
                let pin = target.and_then(|(file, range)| {
                    self.model.update(cx, |model, _| {
                        let document = model.project.as_mut()?.document_mut(&file)?;
                        let number = document.pin(range);
                        Some((file, number))
                    })
                });
                self.serial += 1;
                Popup {
                    id: self.serial,
                    body,
                    pin,
                    proposal: None,
                    message: None,
                    refused: None,
                    folded: false,
                    wide: false,
                    plays: 0,
                    limit: PAGE,
                }
            }
        };
        let id = popup.id;
        // 入力欄のないものは、そのままソースに入力できるようにする。
        let focus = self.first_input(&popup, cx).unwrap_or(self.editor.focus_handle(cx));
        self.refocus = Some(focus);
        self.popups.insert(0, popup);
        self.active = Some(id);
        self.column.set_offset(point(px(0.), px(0.)));
        cx.notify();
        id
    }

    fn first_input(&self, popup: &Popup, cx: &App) -> Option<FocusHandle> {
        if popup.proposal.is_some() {
            return Some(self.focus.clone());
        }
        match &popup.body {
            Body::Form(form) => form.inputs(cx).into_iter().next(),
            Body::Grid(grid) => Some(grid.input.read(cx).focus_handle(cx)),
            Body::Formula(board) => Some(board.focus_handle(cx)),
            Body::Flow(chart) => Some(chart.focus_handle(cx)),
            Body::Search => Some(self.query.read(cx).focus_handle(cx)),
            _ => None,
        }
    }

    /// 対象のいまの範囲。対象のないものと、消えたものは `None`。
    pub(super) fn target_of(&self, popup: &Popup, cx: &App) -> Option<(String, Range<usize>)> {
        let (file, number) = popup.pin.as_ref()?;
        let document = self.model.read(cx).project.as_ref()?.document(file)?;
        Some((file.clone(), document.pinned(*number)?))
    }

    /// 対象がソースから消えたか。
    fn is_gone(&self, popup: &Popup, cx: &App) -> bool {
        popup.pin.is_some() && self.target_of(popup, cx).is_none()
    }

    fn release(&mut self, popup: &Popup, cx: &mut Context<Self>) {
        let Some((file, number)) = &popup.pin else { return };
        self.model.update(cx, |model, _| {
            if let Some(document) = model.project.as_mut().and_then(|p| p.document_mut(file)) {
                document.unpin(*number);
            }
        });
    }

    fn take(&mut self, id: usize, cx: &mut Context<Self>) -> Option<Popup> {
        let at = self.popups.iter().position(|popup| popup.id == id)?;
        let mut popup = self.popups.remove(at);
        if let Body::Compare(compare) = &mut popup.body {
            compare.release(cx);
        }
        self.fade(id, at, cx);
        self.drop_diagrams(cx);
        if self.active == Some(id) {
            self.active = self.popups.first().map(|popup| popup.id);
        }
        self.refocus = Some(self.editor.focus_handle(cx));
        Some(popup)
    }

    /// 閉じた跡を縮めながら消し、下のものを滑らかに詰める。
    fn fade(&mut self, id: usize, at: usize, cx: &mut Context<Self>) {
        let size = self.sizes.borrow().iter().find(|(known, _)| *known == id).map(|found| found.1);
        let Some(size) = size.filter(|_| !cx.reduce_motion()) else { return };
        self.leaving.push(Leaving { id, at, size });
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(LEAVE)).await;
            let _ = this.update(cx, |this, cx| {
                this.leaving.retain(|leaving| leaving.id != id);
                cx.notify();
            });
        })
        .detach();
    }

    /// 用の済んだものを片付ける。
    pub(super) fn finish_popup(&mut self, id: usize, cx: &mut Context<Self>) {
        if let Some(popup) = self.take(id, cx) {
            self.release(&popup, cx);
        }
        cx.notify();
    }

    /// 閉じる。入力した内容があれば、戻せるように残しておく。
    pub(super) fn close_popup(&mut self, id: usize, cx: &mut Context<Self>) {
        let Some(popup) = self.take(id, cx) else { return };
        let filled = match &popup.body {
            Body::Form(form) => form.is_filled(cx),
            Body::Grid(grid) => grid.is_filled(cx),
            Body::Formula(board) => board.read(cx).is_filled(cx),
            Body::Flow(chart) => chart.read(cx).is_filled(cx),
            _ => false,
        };
        if filled {
            self.forget_closed(cx);
            self.model.update(cx, |model, _| model.notice = None);
            self.closed = Some(popup);
        } else {
            self.release(&popup, cx);
        }
        cx.notify();
    }

    pub(super) fn forget_closed(&mut self, cx: &mut Context<Self>) {
        if let Some(popup) = self.closed.take() {
            self.release(&popup, cx);
        }
    }

    pub fn reopen_closed(&mut self, cx: &mut Context<Self>) {
        let Some(popup) = self.closed.take() else { return };
        self.active = Some(popup.id);
        self.refocus = self.first_input(&popup, cx);
        self.popups.insert(0, popup);
        cx.notify();
    }

    /// 閉じたものの名前。
    pub(super) fn closed_title(&self) -> Option<String> {
        self.closed.as_ref().map(|popup| self.title_of(popup))
    }

    /// Esc。差分を出していれば中身に戻し、そうでなければ閉じる。
    pub(super) fn go_back(&mut self, cx: &mut Context<Self>) {
        let Some(popup) = self.active_mut() else { return };
        let id = popup.id;
        if popup.proposal.is_some() && !matches!(popup.body, Body::Changes) {
            popup.proposal = None;
            popup.limit = PAGE;
            let popup = self.popup(id).expect("いま見つけた");
            self.refocus = self.first_input(popup, cx);
            cx.notify();
        } else {
            self.close_popup(id, cx);
        }
    }

    // ---- 操作しているもの ----

    pub(super) fn popup(&self, id: usize) -> Option<&Popup> {
        self.popups.iter().find(|popup| popup.id == id)
    }

    pub(super) fn active(&self) -> Option<&Popup> {
        self.active.and_then(|id| self.popup(id)).or(self.popups.first())
    }

    pub(super) fn active_mut(&mut self) -> Option<&mut Popup> {
        let id = self.active()?.id;
        self.popups.iter_mut().find(|popup| popup.id == id)
    }

    /// ポップアップの中の操作。押したものを、操作中のものにしてから行う。
    pub(super) fn act<E: 'static>(
        popup: &Popup,
        cx: &mut Context<Self>,
        run: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> impl Fn(&E, &mut Window, &mut App) + 'static {
        let id = popup.id;
        cx.listener(move |this, _: &E, window, cx| {
            this.active = Some(id);
            run(this, window, cx);
        })
    }

    /// ファイルを選び終えたときなど、後から戻ってくる操作。閉じられていたら行わない。
    pub(super) fn resume(&mut self, id: usize) -> bool {
        let open = self.popup(id).is_some();
        if open {
            self.active = Some(id);
        }
        open
    }

    pub(super) fn is_open(&self, test: impl Fn(&Body) -> bool) -> bool {
        self.popups.iter().any(|popup| test(&popup.body))
    }

    /// 操作しているものの名前。何も出していなければ `pdf`。
    pub fn screen(&self) -> &'static str {
        match self.active() {
            Some(popup) if popup.proposal.is_some() => "changes",
            Some(popup) => popup.body.name(),
            None => "pdf",
        }
    }

    /// 通し確認用。出しているものを、上から順に。
    #[doc(hidden)]
    pub fn screens(&self) -> Vec<&'static str> {
        self.popups.iter().map(|popup| popup.body.name()).collect()
    }

    /// 通し確認用。操作できなかった理由。
    #[doc(hidden)]
    pub fn message(&self) -> Option<&str> {
        self.active()?.message.as_deref()
    }

    /// 通し確認用。指定したものを、操作中のものにする。
    #[doc(hidden)]
    pub fn activate(&mut self, name: &str) {
        let found = self.popups.iter().find(|popup| popup.body.name() == name);
        self.active = Some(found.unwrap_or_else(|| panic!("{name} が出ていない")).id);
    }

    #[doc(hidden)]
    pub fn forget(&mut self, cx: &mut Context<Self>) {
        self.forget_closed(cx);
        cx.notify();
    }

    #[doc(hidden)]
    pub fn widen(&mut self, wide: bool, cx: &mut Context<Self>) {
        if let Some(popup) = self.active_mut() {
            popup.wide = wide;
        }
        cx.notify();
    }

    pub(super) fn kept_screens(&self) -> String {
        let names = self.popups.iter().rev().filter(|popup| popup.body.is_kept());
        names.map(|popup| popup.body.name()).collect::<Vec<_>>().join(",")
    }

    pub(super) fn reopen_screens(&mut self, names: &str, cx: &mut Context<Self>) {
        for name in names.split(',') {
            match name {
                "search" => _ = self.open_popup(Body::Search, None, cx),
                "problems" => _ = self.open_popup(Body::Problems, None, cx),
                "options" => _ = self.open_popup(Body::Options, None, cx),
                "templates" => self.show_templates(cx),
                _ => {}
            }
        }
    }

    // ---- 本文の変更に合わせる ----

    /// 本文やカーソルが動いた後に、出している差分と問題を作り直す。
    pub(super) fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reload_grids(window, cx);
        let problems = self
            .is_open(|body| matches!(body, Body::Problem(_)))
            .then(|| self.model.read(cx).problems());
        for popup in &mut self.popups {
            let (Body::Problem(problem), Some(all)) = (&mut popup.body, &problems) else {
                continue;
            };
            let line = problem.line.unwrap_or(0);
            let same = all.iter().filter(|other| {
                (&other.rule, &other.message, &other.file)
                    == (&problem.rule, &problem.message, &problem.file)
            });
            if let Some(now) = same.min_by_key(|other| other.line.unwrap_or(0).abs_diff(line)) {
                *problem = now.clone();
            }
        }
        let stamp = self.stamp(cx);
        let old: Vec<(usize, Source)> = self
            .popups
            .iter()
            .filter_map(|popup| Some((popup.id, popup.proposal.as_ref()?)))
            .filter(|(_, proposal)| proposal.stamp != stamp)
            // 直し方は、調べ直しが済んでから作り直す。
            .filter(|(_, proposal)| {
                !(matches!(proposal.source, Source::Fix(_)) && self.model.read(cx).is_unchecked())
            })
            .map(|(id, proposal)| (id, proposal.source.clone()))
            .collect();
        for (id, source) in old {
            let Some(popup) = self.popup(id) else { continue };
            let result = self.make(popup, source, cx);
            let Some(popup) = self.popups.iter_mut().find(|popup| popup.id == id) else {
                continue;
            };
            match result {
                Ok(proposal) => popup.proposal = Some(proposal),
                Err(message) => {
                    let source = popup.proposal.take().map(|proposal| proposal.source);
                    popup.refused = source.map(|source| (source, stamp.clone()));
                    popup.message = Some(message);
                }
            }
        }
        for number in 0..self.popups.len() {
            let popup = &self.popups[number];
            let Some((source, old)) = &popup.refused else { continue };
            if *old == stamp {
                continue;
            }
            // 入れられる所へ動いても、確認へは勝手に進まない。
            let source = source.clone();
            let left =
                popup.message.as_ref().and_then(|_| self.make(popup, source.clone(), cx).err());
            let popup = &mut self.popups[number];
            popup.refused = left.is_some().then(|| (source, stamp.clone()));
            popup.message = left;
        }
    }

    // ---- 描画 ----

    fn title_of(&self, popup: &Popup) -> String {
        if let Some(proposal) = &popup.proposal {
            return proposal.title.clone();
        }
        match &popup.body {
            Body::Problems | Body::Problem(_) => "問題".into(),
            Body::Form(form) => form.title.clone(),
            Body::Grid(_) => "表を編集".into(),
            Body::Formula(_) if popup.pin.is_some() => "数式を編集".into(),
            Body::Formula(_) => "数式を入れる".into(),
            Body::Flow(_) if popup.pin.is_some() => "フローを編集".into(),
            Body::Flow(_) => "フローを入れる".into(),
            Body::Width => "表の幅を収める".into(),
            Body::Search => "検索".into(),
            Body::Works(_) => "文献".into(),
            Body::Compare(_) => "PDF を比べる".into(),
            Body::Templates => "テンプレート".into(),
            Body::Template(detail) => detail.name().to_owned(),
            Body::Versions(versions) => versions.title(),
            Body::Common(_) => "共通の決まりを取り出す".into(),
            Body::Options => "設定".into(),
            Body::Encodings => "読める文を選んでください".into(),
            Body::Log(_) => "TeX の記録".into(),
            Body::Changes => "変更の確認".into(),
        }
    }

    pub(super) fn render_popups(
        &self,
        room: Size<Pixels>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.popups.is_empty() && self.leaving.is_empty() {
            return None;
        }
        let left = EDGE * 4. + SIDEBAR + BAR;
        let limit = (room.width.as_f32() - left).max(300.);
        let mut ids: Vec<usize> = self.popups.iter().map(|popup| popup.id).collect();
        let mut popups: Vec<_> =
            self.popups.iter().map(|popup| self.render_popup(popup, limit, cx)).collect();
        for leaving in &self.leaving {
            // 戻したものは、もう消さない。
            if ids.contains(&leaving.id) {
                continue;
            }
            let (at, size, card) = (leaving.at.min(popups.len()), leaving.size, self.theme.card);
            let ghost = div()
                .flex_none()
                .w(size.width)
                .rounded(px(14.))
                .bg(card)
                .shadow_lg()
                .with_animation(("leave", leaving.id), motion::ease(LEAVE), move |d, part| {
                    let left = 1. - part;
                    d.h(size.height * left).mb(px(-GAP * part)).opacity(left * left)
                });
            ids.insert(at, leaving.id);
            popups.insert(at, ghost.into_any_element());
        }
        let sizes = self.sizes.clone();
        Some(
            div()
                .on_children_prepainted(move |all, _, _| {
                    *sizes.borrow_mut() =
                        ids.iter().copied().zip(all.iter().map(|bounds| bounds.size)).collect();
                })
                .id("popups")
                .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                    this.add_images(paths.paths(), window, cx);
                }))
                .absolute()
                .right_0()
                .top(px(HEADER))
                .max_h(room.height - px(HEADER))
                // 影が切れないように、端を空ける。
                .pl(px(EDGE * 2.))
                .pr(px(EDGE))
                .pb(px(EDGE))
                .overflow_y_scroll()
                .track_scroll(&self.column)
                .occlude()
                .flex()
                .flex_col()
                .items_end()
                .gap(px(GAP))
                .children(popups)
                .into_any_element(),
        )
    }

    fn render_popup(&self, popup: &Popup, limit: f32, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let id = popup.id;
        let can_widen = !popup.folded && (popup.body.can_widen() || popup.proposal.is_some());
        let wide = popup.wide && can_widen;
        let width = if wide { WIDE } else { NARROW }.min(limit);
        let title = self.title_of(popup);
        let hover = theme.ink(0.05);
        let head = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(12.))
            .child(
                div()
                    .id("fold")
                    .role(Role::Button)
                    .aria_label(title.clone())
                    .flex_1()
                    .min_w_0()
                    .h(px(32.))
                    .px(px(8.))
                    .rounded(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .cursor_pointer()
                    .hover(move |style| style.bg(hover))
                    .child(
                        icon(if popup.folded { glyph::RIGHT } else { glyph::DOWN }, 10.)
                            .text_color(theme.sub),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .on_click(Self::act(popup, cx, move |this, _, cx| {
                        if let Some(popup) = this.active_mut() {
                            popup.folded = !popup.folded;
                        }
                        cx.notify();
                    })),
            )
            .when(can_widen && limit > NARROW, |d| {
                let label = if wide { "狭める" } else { "広げる" };
                d.child(link("widen", label, &theme).on_click(Self::act(
                    popup,
                    cx,
                    move |this, _, cx| this.widen(!wide, cx),
                )))
            })
            .child(
                div()
                    .id("close")
                    .role(Role::Button)
                    .aria_label("閉じる")
                    .flex_none()
                    .size(px(32.))
                    .rounded(px(8.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |style| style.bg(hover))
                    .tooltip(tip("閉じる", theme))
                    .child(icon(glyph::CLOSE, 10.))
                    .on_click(cx.listener(move |this, _, _, cx| this.close_popup(id, cx))),
            );
        div()
            .id(("popup", id))
            .role(Role::Group)
            .capture_any_mouse_down(cx.listener(move |this, _, _, _| this.active = Some(id)))
            .flex_none()
            .w(px(width))
            .p(px(10.))
            .rounded(px(14.))
            .bg(theme.card)
            .shadow_lg()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(head)
            .when(!popup.folded, |d| {
                // 差分と中身を切り替えたときも、ふわりと入れ替える。
                let shown = usize::from(popup.proposal.is_some());
                d.child(self.render_body(popup, cx).with_animation(
                    ("body", shown),
                    motion::ease(260),
                    |d, part| d.opacity(part),
                ))
            })
            .with_animation(("enter", id), motion::ease(320), |d, part| {
                d.opacity(part).mt(px(-14. * (1. - part)))
            })
            .into_any_element()
    }

    fn render_body(&self, popup: &Popup, cx: &mut Context<Self>) -> Div {
        if self.is_gone(popup, cx) {
            return div().px(px(12.)).pb(px(8.)).child("対象がソースからなくなりました");
        }
        if let Some(proposal) = &popup.proposal {
            return self.render_changes(popup, proposal, cx);
        }
        match &popup.body {
            Body::Problems => self.render_problems(popup, cx),
            Body::Problem(problem) => self.render_problem(popup, problem, cx),
            Body::Form(form) => self.render_form(popup, form, cx),
            Body::Grid(grid) => self.render_grid(popup, grid, cx),
            Body::Formula(board) => self.render_formula(popup, board, cx),
            Body::Flow(chart) => self.render_flow(popup, chart, cx),
            Body::Width => self.render_width(popup, cx),
            Body::Search => self.render_search(popup, cx),
            Body::Works(works) => self.render_works(popup, works, cx),
            Body::Compare(compare) => self.render_compare(popup, compare, cx),
            Body::Templates => self.render_templates(popup, cx),
            Body::Template(detail) => self.render_template(popup, detail, cx),
            Body::Versions(versions) => self.render_versions(popup, versions, cx),
            Body::Common(chosen) => self.render_common(popup, chosen, cx),
            Body::Options => self.render_options(popup, cx),
            Body::Encodings => self.render_encodings(cx),
            Body::Log(line) => self.render_log(popup, *line, cx),
            Body::Changes => div(),
        }
    }

    /// 中身の下に置く、操作できなかった理由と操作。
    pub(super) fn footer(&self, popup: &Popup) -> Div {
        div().flex().items_center().gap(px(12.)).pl(px(12.)).child(
            div().flex_1().min_w_0().text_color(self.theme.danger).children(popup.message.clone()),
        )
    }

    /// 長い一覧の続き。
    pub(super) fn more(&self, popup: &Popup, cx: &mut Context<Self>) -> Div {
        div().p(px(12.)).child(link("more", "さらに表示", &self.theme).on_click(Self::act(
            popup,
            cx,
            |this, _, cx| {
                if let Some(popup) = this.active_mut() {
                    popup.limit += PAGE;
                }
                cx.notify();
            },
        )))
    }
}
