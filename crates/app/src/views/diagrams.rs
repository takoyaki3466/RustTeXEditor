//! 直し方の図解。開いたときに1回だけ動き、最後のコマで止まる。

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    Animation, AnimationExt as _, AnyElement, Context, Corners, Image, ImageFormat, RenderImage,
    Role, canvas, div, prelude::*, px,
};
use te_core::explain::Diagram;

use super::Root;
use super::popup::{Body, Popup};

/// 1つの図解を、明るい画面用と暗い画面用に分けて持つ。
macro_rules! art {
    ($($diagram:ident $name:literal),+ $(,)?) => {
        fn bytes(diagram: Diagram, dark: bool) -> &'static [u8] {
            match (diagram, dark) {
                $((Diagram::$diagram, false) => {
                    include_bytes!(concat!("../../assets/diagrams/", $name, "-light.gif"))
                }
                (Diagram::$diagram, true) => {
                    include_bytes!(concat!("../../assets/diagrams/", $name, "-dark.gif"))
                })+
            }
        }
    };
}

art!(
    Command "command",
    Brace "brace",
    Environment "environment",
    Math "math",
    Special "special",
    File "file",
    Package "package",
    Reference "reference",
    Citation "citation",
    Label "label",
    Columns "columns",
    Overfull "overfull",
);

/// 読み込んだ図解。見る間だけ持つ。
pub(super) type Loaded = RefCell<HashMap<(Diagram, bool), Arc<RenderImage>>>;

impl Root {
    fn art(&self, diagram: Diagram, cx: &gpui::App) -> Option<Arc<RenderImage>> {
        let key = (diagram, self.theme.dark);
        if let Some(known) = self.diagrams.borrow().get(&key) {
            return Some(known.clone());
        }
        let gif = Image::from_bytes(ImageFormat::Gif, bytes(key.0, key.1).to_vec());
        let image = gif.to_image_data(cx.svg_renderer()).ok()?;
        self.diagrams.borrow_mut().insert(key, image.clone());
        Some(image)
    }

    /// 問題のポップアップがなくなったら、図解を手放す。
    pub(super) fn drop_diagrams(&self, cx: &mut Context<Self>) {
        if self.is_open(|body| matches!(body, Body::Problem(_))) {
            return;
        }
        for (_, image) in self.diagrams.borrow_mut().drain() {
            cx.defer(move |cx| cx.drop_image(image, None));
        }
    }

    pub(super) fn render_diagram(
        &self,
        popup: &Popup,
        diagram: Diagram,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let image = self.art(diagram, cx)?;
        // それぞれのコマが終わる時刻。
        let mut ends = Vec::new();
        let mut total = Duration::ZERO;
        for frame in 0..image.frame_count() {
            total += Duration::from(image.delay(frame));
            ends.push(total);
        }
        let size = image.size(0);
        let ratio = size.width.0 as f32 / size.height.0 as f32;
        let play = Animation::new(total).with_max_fps(30.);
        let paint = move |part: f32| {
            let now = total.mul_f32(part.clamp(0., 1.));
            let frame = ends.partition_point(|end| *end <= now).min(ends.len() - 1);
            let image = image.clone();
            canvas(
                |_, _, _| {},
                move |bounds, (), window, _| {
                    let corners = Corners::all(px(10.));
                    let _ = window.paint_image(bounds, bounds, corners, image, frame, false);
                },
            )
            .size_full()
        };
        let picture = div()
            .id("diagram")
            .role(Role::Button)
            .aria_label("図解をもう一度再生")
            .mx(px(12.))
            .cursor_pointer()
            .aspect_ratio(ratio)
            .on_click(Self::act(popup, cx, |this, _, cx| {
                if let Some(popup) = this.active_mut() {
                    popup.plays += 1;
                }
                cx.notify();
            }))
            .child(div().size_full().with_animation(
                ("play", popup.plays),
                play,
                move |d, part| d.child(paint(part)),
            ));
        Some(picture.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_diagram_is_embedded_within_two_megabytes() {
        let mut total = 0;
        for (diagram, name) in Diagram::ALL {
            for dark in [false, true] {
                let data = bytes(diagram, dark);
                assert!(data.starts_with(b"GIF89a"), "{name}");
                total += data.len();
            }
        }
        assert!(total < 2 * 1024 * 1024, "{total}");
    }
}
