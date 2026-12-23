//! PDF の表示。見えているページだけを絵にする。

use std::collections::HashMap;
use std::sync::Arc;

use gpui::{
    Bounds, Context, Corners, Entity, IntoElement, Pixels, RenderImage, ScrollEvent, Styled,
    Subscription, Window, canvas, div, fill, point, prelude::*, px, size,
};

use crate::model::{Event, Model};
use crate::theme::Theme;

const GAP: f32 = 16.;
/// 影と端のための余白。
const EDGE: f32 = 8.;

struct Shown {
    image: Arc<RenderImage>,
    width: u32,
}

pub struct Preview {
    model: Entity<Model>,
    /// 幅いっぱいを 1 とする。
    zoom: f32,
    scroll: Pixels,
    side: Pixels,
    images: HashMap<usize, Shown>,
    loading: HashMap<usize, u32>,
    generation: u64,
    _model: [Subscription; 2],
}

impl Preview {
    pub fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        let events = cx.subscribe(&model, |this, _, event, cx| match event {
            // 同じ文書を作り直したときは、見ている場所と前の絵を保つ（ちらつかせない）。
            Event::PdfChanged => {
                this.generation += 1;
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
            Event::Jump(_) => {}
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
        let limit = (top - px(GAP - EDGE) - bounds.size.height).max(px(0.));
        self.scroll = self.scroll.clamp(px(0.), limit);
        let over = ((width - room) / 2.).max(px(0.));
        self.side = self.side.clamp(-over, over);
        let left = (room - width) / 2. - self.side;
        let moved = point(bounds.left() + left, bounds.top() - self.scroll);
        places.iter().map(|place| *place + moved).collect()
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
    ) -> Vec<(Bounds<Pixels>, Option<Arc<RenderImage>>)> {
        let places = self.places(bounds, cx);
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
        shown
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
            .child(
                canvas(
                    move |bounds, window, cx| {
                        let scale = window.scale_factor();
                        this.update(cx, |this, cx| this.arrange(bounds, scale, cx))
                    },
                    move |_, pages, window, _| {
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
                    },
                )
                .size_full(),
            )
    }
}
