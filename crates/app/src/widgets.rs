//! 画面で使い回す部品。押せるものには、読み上げ用の役割と名前を必ず付ける。

use std::rc::Rc;

use gpui::{
    AnimationExt as _, AnyView, App, Bounds, Context, Div, ElementId, Entity, FontWeight,
    HitboxBehavior, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    ParentElement, Pixels, Render, Role, SharedString, Stateful, Styled, StyledText, Toggled,
    Window, canvas, div, fill, point, prelude::*, px,
};

use crate::glass::surface;
use crate::input::TextInput;
use crate::theme::{Theme, alpha};

const ICON_FONT: &str = "Segoe Fluent Icons";

/// Segoe Fluent Icons の文字。
pub mod glyph {
    pub const WARNING: &str = "\u{E7BA}";
    pub const MINIMIZE: &str = "\u{E921}";
    pub const MAXIMIZE: &str = "\u{E922}";
    pub const RESTORE: &str = "\u{E923}";
    pub const CLOSE: &str = "\u{E8BB}";
    pub const DOWN: &str = "\u{E70D}";
    pub const UP: &str = "\u{E70E}";
    pub const CHECK: &str = "\u{E73E}";
    pub const SEARCH: &str = "\u{E721}";
    pub const LEFT: &str = "\u{E76B}";
    pub const RIGHT: &str = "\u{E76C}";
}

pub fn icon(glyph: &'static str, size: f32) -> Div {
    div().flex_none().font_family(ICON_FONT).text_size(px(size)).line_height(px(size)).child(glyph)
}

/// 線の太さをそろえた、24×24 の絵。色は文字と同じになる。
pub mod drawing {
    pub const FIGURE: &str = include_str!("../assets/icons/figure.svg");
    pub const FLOW: &str = include_str!("../assets/icons/flow.svg");
    pub const TABLE: &str = include_str!("../assets/icons/table.svg");
    pub const FORMULA: &str = include_str!("../assets/icons/formula.svg");
    pub const CODE: &str = include_str!("../assets/icons/code.svg");
    pub const LINK: &str = include_str!("../assets/icons/link.svg");
    pub const HEADING: &str = include_str!("../assets/icons/heading.svg");
    pub const REFERENCE: &str = include_str!("../assets/icons/reference.svg");
    pub const BOOKS: &str = include_str!("../assets/icons/books.svg");
    pub const SEARCH: &str = include_str!("../assets/icons/search.svg");
    pub const TEMPLATE: &str = include_str!("../assets/icons/template.svg");
    pub const SETTINGS: &str = include_str!("../assets/icons/settings.svg");
}

pub fn drawing(data: &str, size: f32, color: impl Into<gpui::Hsla>) -> gpui::Svg {
    gpui::svg().data(data.as_bytes()).flex_none().size(px(size)).text_color(color.into())
}

/// 画面の動き。Windows で動きを減らす設定なら、GPUI が最後の形だけを出す。
pub mod motion {
    use std::time::Duration;

    use gpui::{Animation, SpringAnimation, SpringConfig, ease_out_quint};

    /// 押したものに付いてくる動き。途中で押し直しても、その場所から続く。
    pub fn spring(to: f32) -> SpringAnimation<f32> {
        SpringAnimation::new(SpringConfig::new(520., 40., 1.)).to(to)
    }

    /// 現れるもの、消えるものの動き。
    pub fn ease(milliseconds: u64) -> Animation {
        Animation::new(Duration::from_millis(milliseconds)).with_easing(ease_out_quint())
    }
}

fn blend(from: gpui::Rgba, to: gpui::Hsla, part: f32) -> gpui::Rgba {
    let to = gpui::Rgba::from(to);
    let mix = |a: f32, b: f32| a + (b - a) * part;
    gpui::Rgba {
        r: mix(from.r, to.r),
        g: mix(from.g, to.g),
        b: mix(from.b, to.b),
        a: mix(from.a, to.a),
    }
}

struct Tip {
    text: SharedString,
    theme: Theme,
}

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let back = if self.theme.dark { gpui::rgb(0x2c2c31) } else { gpui::rgb(0xffffff) };
        div()
            .px_2()
            .py_1()
            .rounded(px(7.))
            .bg(back)
            .border_1()
            .border_color(self.theme.line)
            .shadow_md()
            .text_size(px(12.))
            .text_color(self.theme.text)
            .child(self.text.clone())
    }
}

pub fn tip(
    text: impl Into<SharedString>,
    theme: Theme,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text = text.into();
    move |_, cx| cx.new(|_| Tip { text: text.clone(), theme }).into()
}

/// 操作をまとめて載せる、両端の丸いガラス。
pub fn capsule(theme: &Theme) -> Div {
    div()
        .relative()
        .flex_none()
        .h(px(40.))
        .rounded_full()
        .flex()
        .items_center()
        .block_mouse_except_scroll()
        .child(surface(theme, false, 20.))
}

/// 面の上に置く、ガラスではない普通のボタン。
pub fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    primary: bool,
    theme: &Theme,
) -> Stateful<Div> {
    let label = label.into();
    let (accent, hover) = (theme.accent, theme.ink(0.10));
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.clone())
        .flex_none()
        .h(px(32.))
        .px(px(14.))
        .rounded(px(10.))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .active(|style| style.opacity(0.75))
        .map(|d| {
            if primary {
                d.bg(accent)
                    .text_color(gpui::white())
                    .font_weight(FontWeight::SEMIBOLD)
                    .hover(move |style| style.bg(alpha(accent, 0.88)))
            } else {
                d.bg(theme.ink(0.05)).hover(move |style| style.bg(hover))
            }
        })
        .child(label)
}

/// 文の横に置く、文字だけの操作。
pub fn link(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    theme: &Theme,
) -> Stateful<Div> {
    let label = label.into();
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.clone())
        .flex_none()
        .cursor_pointer()
        .text_color(theme.accent)
        .hover(|style| style.underline())
        .child(label)
}

/// 絵だけの小さなボタン。名前は、説明の吹き出しと読み上げに使う。
pub fn icon_button(
    id: impl Into<ElementId>,
    glyph: &'static str,
    label: &'static str,
    on: bool,
    theme: &Theme,
) -> Stateful<Div> {
    let (hover, theme) = (theme.ink(0.06), *theme);
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .aria_toggled(if on { Toggled::True } else { Toggled::False })
        .relative()
        .flex_none()
        .size(px(36.))
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .when(on, |d| d.text_color(theme.accent))
        .hover(move |style| style.bg(hover))
        .tooltip(tip(label, theme))
        .child(icon(glyph, 14.))
}

pub fn switch(
    id: impl Into<ElementId>,
    label: &'static str,
    on: bool,
    theme: &Theme,
) -> Stateful<Div> {
    let (off, accent) = (alpha(theme.sub, 0.4), theme.accent);
    let place = if on { 1. } else { 0. };
    div()
        .id(id)
        .role(Role::Switch)
        .aria_label(label)
        .aria_toggled(if on { Toggled::True } else { Toggled::False })
        .relative()
        .flex_none()
        .w(px(40.))
        .h(px(24.))
        .rounded_full()
        .cursor_pointer()
        .bg(off)
        .child(div().absolute().inset_0().rounded_full().bg(accent).with_spring(
            "track",
            motion::spring(place),
            |d, at| d.opacity(at.clamp(0., 1.)),
        ))
        .child(
            div()
                .absolute()
                .top(px(2.))
                .h(px(20.))
                .rounded_full()
                .bg(gpui::white())
                .shadow_sm()
                .with_spring("thumb", motion::spring(place), |d, at| {
                    // 動いている間だけ、少し横に伸びる。
                    let at = at.clamp(0., 1.);
                    let stretch = 16. * at * (1. - at);
                    d.w(px(20. + stretch)).left(px(2. + (16. - stretch) * at))
                }),
        )
}

/// 左右に動かすつまみ。`held` はつかんでいる間だけ真にする。
/// `change` には動かしている間の値を、`finish` には離したことを渡す。
pub fn slider(
    label: &'static str,
    value: u8,
    held: bool,
    theme: &Theme,
    change: impl Fn(u8, &mut Window, &mut App) + 'static,
    finish: impl Fn(&mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    const WIDTH: f32 = 210.;
    const KNOB: f32 = 20.;
    let (ratio, theme) = (f32::from(value) / 100., *theme);
    let bar = canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |bounds, hitbox, window, _| {
            let y = bounds.center().y;
            let (left, room) = (bounds.left() + px(KNOB / 2.), bounds.size.width - px(KNOB));
            let track =
                |to: Pixels| Bounds::from_corners(point(left, y - px(2.)), point(to, y + px(2.)));
            let rest = fill(track(left + room), theme.ink(0.13));
            window.paint_quad(rest.corner_radii(px(2.)));
            window.paint_quad(fill(track(left + room * ratio), theme.accent).corner_radii(px(2.)));
            let at = move |x: Pixels| {
                ((x - left).as_f32() / room.as_f32() * 100.).round().clamp(0., 100.) as u8
            };
            let change = Rc::new(change);
            let start = change.clone();
            window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                if phase.bubble() && event.button == MouseButton::Left && hitbox.is_hovered(window)
                {
                    start(at(event.position.x), window, cx);
                }
            });
            if !held {
                return;
            }
            let finish = Rc::new(finish);
            let released = finish.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                if phase.bubble() {
                    if event.pressed_button == Some(MouseButton::Left) {
                        change(at(event.position.x), window, cx);
                    } else {
                        // 窓の外で離されたとき。
                        finish(window, cx);
                    }
                }
            });
            window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                if phase.bubble() && event.button == MouseButton::Left {
                    released(window, cx);
                }
            });
        },
    );
    div()
        .id(label)
        .role(Role::Slider)
        .aria_label(label)
        .aria_numeric_value(value.into())
        .aria_min_numeric_value(0.)
        .aria_max_numeric_value(100.)
        .relative()
        .flex_none()
        .w(px(WIDTH))
        .h(px(26.))
        .cursor_pointer()
        .child(bar.absolute().inset_0())
        .child(
            div()
                .absolute()
                .top(px(3.))
                .left(px((WIDTH - KNOB) * ratio))
                .size(px(KNOB))
                .rounded_full()
                .bg(gpui::white())
                .shadow_md(),
        )
}

/// TeX を含む文字。日本語の書体が「¥」の形で描く「\」だけ、別の書体にする。
#[derive(IntoElement)]
pub struct Source(SharedString);

pub fn source(text: impl Into<SharedString>) -> Source {
    Source(text.into())
}

impl RenderOnce for Source {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        let run = window.text_style().to_run(self.0.len());
        let runs = crate::editor::backslashes(&self.0, vec![run]);
        StyledText::new(self.0).with_runs(runs)
    }
}

/// 1行の入力欄。
pub fn input_box(input: &Entity<TextInput>, theme: &Theme, cx: &mut App) -> Div {
    input.update(cx, |input, _| input.set_colors(theme.sub, theme.accent));
    div()
        .flex_1()
        .min_w_0()
        .h(px(32.))
        .px(px(10.))
        .rounded(px(9.))
        .bg(theme.ink(0.05))
        .flex()
        .items_center()
        .child(input.clone())
}

/// 押せる行。`detail` は2行目に小さく出す。
pub fn row(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    detail: impl Into<SharedString>,
    theme: &Theme,
) -> Stateful<Div> {
    let (label, detail) = (label.into(), detail.into());
    let hover = theme.ink(0.05);
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.clone())
        .flex_none()
        .px(px(12.))
        .py(px(9.))
        .rounded(px(10.))
        .flex()
        .items_center()
        .gap(px(12.))
        .cursor_pointer()
        .hover(move |style| style.bg(hover))
        .child(div().flex_1().min_w_0().child(source(label)).when(!detail.is_empty(), |d| {
            d.child(div().text_color(theme.sub).text_size(px(12.)).child(detail))
        }))
        .child(icon(glyph::RIGHT, 10.).text_color(theme.sub))
}

/// 横に並んだ選択肢の1つ。
pub fn segment(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    on: bool,
    theme: &Theme,
) -> Stateful<Div> {
    let label = label.into();
    let (hover, text) = (theme.ink(0.06), theme.text);
    div()
        .id(id)
        .role(Role::RadioButton)
        .aria_label(label.clone())
        .aria_selected(on)
        .px(px(13.))
        .h(px(26.))
        .rounded(px(8.))
        .flex()
        .items_center()
        .cursor_pointer()
        .when(!on, |d| d.hover(move |style| style.bg(hover)).active(|style| style.opacity(0.6)))
        .child(div().child(source(label)).with_spring(
            "label",
            motion::spring(if on { 1. } else { 0. }),
            move |d, at| d.text_color(blend(text, gpui::white(), at.clamp(0., 1.))),
        ))
}

/// 1つだけ選ぶものの並び。選んだ所へ、下地が滑って移る。
#[derive(IntoElement)]
pub struct Segments {
    id: ElementId,
    theme: Theme,
    on: Option<usize>,
    items: Vec<Stateful<Div>>,
}

pub fn segments(
    id: impl Into<ElementId>,
    theme: &Theme,
    on: Option<usize>,
    items: impl IntoIterator<Item = Stateful<Div>>,
) -> Segments {
    Segments { id: id.into(), theme: *theme, on, items: items.into_iter().collect() }
}

impl RenderOnce for Segments {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        // 前に描いたときの、それぞれの場所。
        let places = window.use_keyed_state(self.id.clone(), cx, |_, _| Vec::new());
        let known: Vec<Bounds<Pixels>> = places.read(cx).clone();
        let accent = self.theme.accent;
        let on = self.on.filter(|on| *on < self.items.len());
        let pill = on.map(|on| {
            // 場所がわかるまでの1回は、下地を出さない。
            let ready = known.len() == self.items.len();
            div().absolute().rounded(px(8.)).bg(accent).when(!ready, |d| d.invisible()).with_spring(
                ("pill", usize::from(ready)),
                motion::spring(on as f32),
                move |d, at| {
                    if !ready {
                        return d;
                    }
                    let at = at.clamp(0., (known.len() - 1) as f32);
                    let (from, to) = (known[at.floor() as usize], known[at.ceil() as usize]);
                    let part = at.fract();
                    let mix = |a: Pixels, b: Pixels| a + (b - a) * part;
                    d.left(mix(from.left(), to.left()))
                        .top(mix(from.top(), to.top()))
                        .w(mix(from.size.width, to.size.width))
                        .h(mix(from.size.height, to.size.height))
                },
            )
        });
        div()
            .id(self.id)
            .relative()
            .flex_none()
            .max_w_full()
            .p(px(2.))
            .rounded(px(10.))
            .bg(self.theme.ink(0.06))
            .children(pill)
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_wrap()
                    .gap(px(2.))
                    .on_children_prepainted(move |all, _, cx| {
                        let Some(first) = all.first().map(|bounds| bounds.origin) else { return };
                        let inset = point(px(2.), px(2.));
                        let now: Vec<_> = all
                            .iter()
                            .map(|bounds| Bounds::new(bounds.origin - first + inset, bounds.size))
                            .collect();
                        if *places.read(cx) != now {
                            places.update(cx, |places, cx| {
                                *places = now;
                                cx.notify();
                            });
                        }
                    })
                    .children(self.items),
            )
    }
}
