//! PDF の表示。見えているページだけを絵にする。

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use gpui::{
    Bounds, Context, Corners, Entity, IntoElement, MouseButton, MouseDownEvent, Pixels,
    RenderImage, ScrollEvent, Styled, Subscription, Window, canvas, div, fill, point, prelude::*,
    px, size,
};

use te_core::synctex::Place;

use crate::model::{Event, Model};
use crate::theme::{Theme, alpha};

const GAP: f32 = 16.;
/// Windows の PDF の単位（1/96 インチ）で表した 1/72 インチ。
const POINT: f32 = 96. / 72.;
/// 影と端のための余白。
const EDGE: f32 = 8.;

struct Shown {
    image: Arc<RenderImage>,
    width: u32,
}

/// ページの場所と、描き終わっていればその画像。
type Placed = (Bounds<Pixels>, Option<Arc<RenderImage>>);

pub struct Preview {
    model: Entity<Model>,
    /// 幅いっぱいを 1 とする。
    zoom: f32,
    scroll: Pixels,
    side: Pixels,
    images: HashMap<usize, Shown>,
    loading: HashMap<usize, u32>,
    generation: u64,
    /// 最後に描いたときの、ページの場所。
    shown: Vec<Bounds<Pixels>>,
    /// 次に描くとき、見せる場所。
    target: Option<Place>,
    marked: Option<Place>,
    /// 滑って向かっている先と、最後に動かした時刻。
    goal: Option<(Pixels, Instant)>,
    _model: [Subscription; 2],
}

impl Preview {
    pub fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        let events = cx.subscribe(&model, |this, _, event, cx| match event {
            // 同じ文書を作り直したときは、見ている場所と前の絵を保つ（ちらつかせない）。
            Event::PdfChanged => {
                this.generation += 1;
                this.marked = None;
                this.loading.clear();
                for shown in this.images.values_mut() {
                    shown.width = 0;
                }
                cx.notify();
            }
            Event::Opened => {
                this.generation += 1;
                this.scroll = px(0.);
                this.side = px(0.);
                this.loading.clear();
                this.images.clear();
                cx.notify();
            }
            Event::Jump(_) | Event::Reloaded(_) | Event::Exported(_) => {}
            Event::Reveal(place) => {
                this.target = Some(*place);
                this.marked = Some(*place);
                cx.notify();
            }
        });
        let changes = cx.observe(&model, |_, _, cx| cx.notify());
        Self {
            model,
            zoom: 1.,
            scroll: px(0.),
            side: px(0.),
            images: HashMap::new(),
            loading: HashMap::new(),
            generation: 0,
            shown: Vec::new(),
            target: None,
            marked: None,
            goal: None,
            _model: [events, changes],
        }
    }

    pub fn zoom(&mut self, by: Option<f32>, cx: &mut Context<Self>) {
        let old = self.zoom;
        self.zoom = by.map_or(1., |by| (old * by).clamp(0.4, 5.));
        self.scroll *= self.zoom / old;
        cx.notify();
    }

    fn wheel(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let delta = event.delta.pixel_delta(px(24.));
        if event.modifiers.control {
            return self.zoom(Some(if delta.y > px(0.) { 1.1 } else { 1. / 1.1 }), cx);
        }
        self.goal = None;
        self.scroll -= delta.y;
        self.side -= delta.x;
        cx.notify();
    }

    /// ページの置き場所。`scroll` もここで範囲に収める。
    fn places(&mut self, bounds: Bounds<Pixels>, cx: &Context<Self>) -> Vec<Bounds<Pixels>> {
        let Some(built) = &self.model.read(cx).built else { return Vec::new() };
        let room = bounds.size.width - px(EDGE * 2.);
        let width = room * self.zoom;
        let mut top = px(EDGE);
        let mut places = Vec::new();
        for (w, h) in built.pdf.pages.iter() {
            let page = size(width, width * (h / w));
            places.push(Bounds::new(point(px(EDGE), top), page));
            top += page.height + px(GAP);
        }
        if let Some(target) = self.target.take()
            && let (Some(place), Some((_, height))) =
                (places.get(target.page), built.pdf.pages.get(target.page))
        {
            let y = place.top() + place.size.height * (target.y as f32 * POINT / height);
            self.goal = Some((y - bounds.size.height * 0.35, Instant::now()));
        }
        let limit = (top - px(GAP - EDGE) - bounds.size.height).max(px(0.));
        if let Some((goal, last)) = self.goal {
            let (goal, now) = (goal.clamp(px(0.), limit), Instant::now());
            // 近づくほど遅くなる。描く間隔が違っても、同じ速さに見える。
            let part = 1. - (-12. * now.duration_since(last).as_secs_f32()).exp();
            self.scroll += (goal - self.scroll) * part;
            let near = (goal - self.scroll).abs() < px(0.5);
            if near || cx.reduce_motion() {
                self.scroll = goal;
            }
            self.goal = (!near && !cx.reduce_motion()).then_some((goal, now));
        }
        self.scroll = self.scroll.clamp(px(0.), limit);
        let over = ((width - room) / 2.).max(px(0.));
        self.side = self.side.clamp(-over, over);
        let left = (room - width) / 2. - self.side;
        let moved = point(bounds.left() + left, bounds.top() - self.scroll);
        places.iter().map(|place| *place + moved).collect()
    }

    /// 2回押した所に当たるソースへ移る。
    fn pressed(&mut self, event: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
        if event.click_count != 2 {
            return;
        }
        let found = self.shown.iter().position(|place| place.contains(&event.position));
        let Some(page) = found else { return };
        let Some(width) = self.model.read(cx).built.as_ref().map(|b| b.pdf.pages[page].0) else {
            return;
        };
        let place = self.shown[page];
        let scale = f64::from(width / POINT / place.size.width.as_f32());
        let at = event.position - place.origin;
        let (x, y) = (f64::from(at.x.as_f32()) * scale, f64::from(at.y.as_f32()) * scale);
        self.model.update(cx, |model, cx| model.find_in_source(page, x, y, cx));
    }

    fn request(&mut self, page: usize, width: u32, cx: &mut Context<Self>) {
        if self.loading.get(&page) == Some(&width)
            || self.images.get(&page).is_some_and(|shown| shown.width == width)
        {
            return;
        }
        let Some(pdf) = self.model.read(cx).built.as_ref().map(|built| built.pdf.clone()) else {
            return;
        };
        self.loading.insert(page, width);
        let generation = self.generation;
        let work = cx.background_executor().spawn(async move { pdf.render(page, width) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                if this.loading.get(&page) == Some(&width) {
                    this.loading.remove(&page);
                }
                match result {
                    Ok(image) => {
                        this.images.insert(page, Shown { image, width });
                        cx.notify();
                    }
                    Err(error) => {
                        log::error!("PDF の {} ページ目を描けない: {error}", page + 1);
                        // 同じ失敗を繰り返さない。
                        this.loading.insert(page, width);
                    }
                }
            });
        })
        .detach();
    }

    fn arrange(
        &mut self,
        bounds: Bounds<Pixels>,
        scale: f32,
        cx: &mut Context<Self>,
    ) -> (Vec<Placed>, Option<Bounds<Pixels>>) {
        let places = self.places(bounds, cx);
        self.shown.clone_from(&places);
        // 1つ前後のページも先に絵にしておく。
        let near = Bounds::new(
            point(bounds.left(), bounds.top() - bounds.size.height * 0.5),
            size(bounds.size.width, bounds.size.height * 2.),
        );
        let mut shown = Vec::new();
        for (page, place) in places.iter().enumerate() {
            let close = place.top() < near.bottom() && place.bottom() > near.top();
            if !close {
                self.images.remove(&page);
                continue;
            }
            let width = (place.size.width.as_f32() * scale).round().clamp(1., 6000.) as u32;
            self.request(page, width, cx);
            shown.push((*place, self.images.get(&page).map(|shown| shown.image.clone())));
        }
        let mark = self.marked.and_then(|mark| {
            let place = places.get(mark.page)?;
            let (width, _) = self.model.read(cx).built.as_ref()?.pdf.pages.get(mark.page)?;
            let length = |value: f64| place.size.width * (value as f32 * POINT / width);
            let origin = place.origin + point(length(mark.x), length(mark.y));
            Some(Bounds::new(origin, size(length(mark.width), length(mark.height))).dilate(px(3.)))
        });
        (shown, mark)
    }
}

impl Render for Preview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::current(&self.model.read(cx).settings, window.appearance());
        let this = cx.entity();
        div()
            .id("pdf")
            .role(gpui::Role::Document)
            .aria_label("PDF")
            .size_full()
            .overflow_hidden()
            .on_scroll(cx.listener(Self::wheel))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::pressed))
            .child(
                canvas(
                    move |bounds, window, cx| {
                        let scale = window.scale_factor();
                        let (shown, moving) = this.update(cx, |this, cx| {
                            let shown = this.arrange(bounds, scale, cx);
                            (shown, this.goal.is_some())
                        });
                        if moving {
                            window.request_animation_frame();
                        }
                        shown
                    },
                    move |_, (pages, mark), window, _| {
                        for (place, image) in pages {
                            let edge = place.dilate(px(1.));
                            window.paint_quad(fill(edge, theme.ink(0.08)));
                            window.paint_quad(fill(place, gpui::white()));
                            if let Some(image) = image {
                                let _ = window.paint_image(
                                    place,
                                    place,
                                    Corners::default(),
                                    image,
                                    0,
                                    false,
                                );
                            }
                        }
                        if let Some(mark) = mark {
                            let color = alpha(theme.accent, 0.18);
                            window.paint_quad(fill(mark, color).corner_radii(px(3.)));
                        }
                    },
                )
                .size_full(),
            )
    }
}
