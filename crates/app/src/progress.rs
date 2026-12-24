//! PDF を作っている間の進みぐあい。
//!
//! TeX は残り時間を出さないので、段階の切り替わりと、前に組んだときの時間から見積もる。

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, Context, Entity, IntoElement, Render, Task, Window, div, linear_color_stop,
    linear_gradient, prelude::*, px, relative,
};

use crate::model::Model;
use crate::theme::Theme;

/// 段階の名前と、始まった時刻。作る側のスレッドが書き足す。
#[derive(Clone, Default)]
pub struct Stages(Arc<Mutex<Vec<(&'static str, Instant)>>>);

impl Stages {
    pub fn begin(&self, name: &'static str) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).push((name, Instant::now()));
    }

    fn list(&self) -> Vec<(&'static str, Instant)> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// 段階ごとにかかった時間。
    pub fn times(&self, end: Instant) -> Vec<Duration> {
        let list = self.list();
        let ends = list.iter().skip(1).map(|(_, start)| *start).chain([end]);
        list.iter().zip(ends).map(|((_, start), end)| end.duration_since(*start)).collect()
    }

    /// いまの段階の名前と、全体のうち終わった割合。
    fn now(&self, past: &[Duration], now: Instant) -> (&'static str, f32) {
        let list = self.list();
        let Some((name, start)) = list.last() else { return ("", 0.) };
        let past: Vec<f32> = past.iter().map(Duration::as_secs_f32).collect();
        (name, part(&past, list.len() - 1, now.duration_since(*start).as_secs_f32()))
    }
}

/// `past` は前に組んだときの段階ごとの秒数。`stage` 番目の段階が始まって `elapsed` 秒。
fn part(past: &[f32], stage: usize, elapsed: f32) -> f32 {
    let total: f32 = past.iter().sum::<f32>().max(0.01);
    // 前より段階が増えたときは、残りを少しずつ使う。
    let Some(expected) = past.get(stage).map(|time| time.max(0.01)) else {
        let last = past.last().copied().unwrap_or(1.).max(0.1);
        return 0.97 + 0.025 * (1. - (-elapsed / last).exp());
    };
    let before: f32 = past[..stage].iter().sum();
    let ratio = elapsed / expected;
    // 見積もりを過ぎたら、止まらずにゆっくり近づく。
    let inside = if ratio <= 1. { 0.9 * ratio } else { 1. - 0.1 * (-9. * (ratio - 1.)).exp() };
    0.97 * (before + expected * inside) / total
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// 入力に合わせた更新。PDF の上端の細い線。
    Edge,
    /// 利用者が頼んだときと、最初の1回。PDF の上の小さなカード。
    Card,
    /// 「PDFを出力」の画面の中。
    Dialog,
}

/// いま作っているもの。
pub struct Working {
    pub id: u64,
    pub place: Place,
    pub started: Instant,
    pub stages: Stages,
    pub past: Vec<Duration>,
}

pub struct Progress {
    model: Entity<Model>,
    /// 出しているもの。0 なら何も出していない。
    id: u64,
    place: Place,
    stage: &'static str,
    shown: f32,
    opacity: f32,
    last: Instant,
    /// 動きを減らす設定で、次に描き直すまで。
    tick: Option<Task<()>>,
}

/// 目標へ近づく割合。描く間隔が変わっても、同じ速さに見える。
fn toward(from: f32, to: f32, step: f32, time: f32) -> f32 {
    from + (to - from) * (1. - (-step / time).exp())
}

impl Progress {
    pub fn new(model: Entity<Model>, _: &mut Context<Self>) -> Self {
        let last = Instant::now();
        Self {
            model,
            id: 0,
            place: Place::Edge,
            stage: "",
            shown: 0.,
            opacity: 0.,
            last,
            tick: None,
        }
    }

    pub fn place(&self, cx: &gpui::App) -> Place {
        self.model.read(cx).working().map_or(Place::Edge, |working| working.place)
    }

    pub fn shown(&self) -> f32 {
        if self.id == 0 { 0. } else { self.shown }
    }

    /// 次に描く形へ進める。何も出さなくてよければ `false`。
    fn step(&mut self, still: bool, cx: &gpui::App) -> bool {
        /// すぐ終わる更新では、出さない。
        const PATIENCE: Duration = Duration::from_millis(250);
        let now = Instant::now();
        let step = now.duration_since(self.last).as_secs_f32().min(0.05);
        self.last = now;
        let model = self.model.read(cx);
        let (target, visible, time);
        if let Some(working) = model.working() {
            if working.id != self.id {
                (self.id, self.shown, self.opacity) = (working.id, 0., 0.);
            }
            self.place = working.place;
            (self.stage, target) = working.stages.now(&working.past, now);
            visible = working.place != Place::Edge || working.started.elapsed() > PATIENCE;
            time = 0.18;
        } else {
            if self.id == 0 {
                return false;
            }
            // できたときだけ、最後まで伸ばしてから消す。
            let made = model.built.as_ref().is_some_and(|built| built.run == self.id);
            target = if made { 1. } else { self.shown };
            visible = made && self.shown < 0.995 && self.opacity > 0.05;
            time = 0.07;
            if self.place == Place::Dialog {
                self.place = Place::Edge;
            }
        }
        if still {
            (self.shown, self.opacity) = (target, f32::from(visible));
        } else {
            // 見積もりが変わっても、戻さない。
            self.shown = toward(self.shown, target.max(self.shown), step, time);
            self.opacity = toward(self.opacity, f32::from(visible), step, 0.09);
        }
        if model.working().is_none() && !visible && self.opacity < 0.01 {
            self.id = 0;
        }
        self.id != 0
    }

    fn bar(&self, height: f32, still: bool, theme: &Theme) -> AnyElement {
        // 塗りの上を、淡い光がゆっくり通る。段階が長くても、止まって見えない。
        let turn = self.model_time() % 1.8 / 1.8;
        let light = |from: f32, to: f32| {
            linear_gradient(
                90.,
                linear_color_stop(gpui::white().opacity(from), 0.),
                linear_color_stop(gpui::white().opacity(to), 1.),
            )
        };
        div()
            .w_full()
            .h(px(height))
            .rounded_full()
            .bg(theme.ink(0.08))
            .child(
                div()
                    .relative()
                    .h_full()
                    .w(relative(self.shown.clamp(0., 1.)))
                    .min_w(px(height))
                    .rounded_full()
                    .overflow_hidden()
                    .bg(theme.accent)
                    .when(!still, |d| {
                        d.child(
                            div()
                                .absolute()
                                .top_0()
                                .h_full()
                                .w(px(96.))
                                .left(relative(turn * 1.4 - 0.3))
                                .flex()
                                .child(div().h_full().flex_1().bg(light(0., 0.45)))
                                .child(div().h_full().flex_1().bg(light(0.45, 0.))),
                        )
                    }),
            )
            .into_any_element()
    }

    fn model_time(&self) -> f32 {
        use std::sync::OnceLock;
        static START: OnceLock<Instant> = OnceLock::new();
        self.last.saturating_duration_since(*START.get_or_init(Instant::now)).as_secs_f32()
    }
}

impl Render for Progress {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let still = cx.reduce_motion();
        if !self.step(still, cx) {
            return div();
        }
        if still {
            // 動きを減らす設定なら、ときどき形だけを新しくする。
            self.tick = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_millis(300)).await;
                let _ = this.update(cx, |_, cx| cx.notify());
            }));
        } else {
            window.request_animation_frame();
        }
        let theme = Theme::current(&self.model.read(cx).settings, window.appearance());
        let label = div().text_size(px(12.)).text_color(theme.sub).child(self.stage);
        let whole = div().opacity(self.opacity);
        match self.place {
            Place::Edge => whole
                .absolute()
                .top(px(5.))
                .left(px(16.))
                .right(px(16.))
                .child(self.bar(3., still, &theme)),
            Place::Card => {
                whole.absolute().bottom(px(18.)).left_0().right_0().flex().justify_center().child(
                    div()
                        .w(px(240.))
                        .px(px(18.))
                        .pt(px(11.))
                        .pb(px(14.))
                        .rounded(px(16.))
                        .bg(theme.card)
                        .shadow_lg()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        // 少し下から、浮かび上がる。
                        .mb(px(-8. * (1. - self.opacity)))
                        .child(label)
                        .child(self.bar(4., still, &theme)),
                )
            }
            Place::Dialog => whole
                .w_full()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(label)
                .child(self.bar(5., still, &theme)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_estimate_never_goes_back_or_finishes_early() {
        let past = [2., 1., 0.5];
        let mut last = 0.;
        // 2つ目が前の3倍かかり、段階が1つ増えた場合。
        for (stage, time) in [(0, 1.5_f32), (1, 3.), (2, 0.4), (3, 5.)] {
            for tick in 0..=50 {
                let now = part(&past, stage, time * tick as f32 / 50.);
                assert!(now + 1e-6 >= last, "{stage} {tick}：{now} < {last}");
                assert!(now < 1.);
                last = now;
            }
        }
        assert!((part(&past, 1, 0.) - 0.97 * 2. / 3.5).abs() < 1e-3);
        assert!(part(&[], 0, 1.) < 1.);
    }

    #[test]
    fn smoothing_does_not_depend_on_the_frame_rate() {
        let slow = toward(0., 1., 0.032, 0.2);
        let fast = toward(toward(0., 1., 0.016, 0.2), 1., 0.016, 0.2);
        assert!((slow - fast).abs() < 1e-5);
    }
}
