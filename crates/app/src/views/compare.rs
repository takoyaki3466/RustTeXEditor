//! 2つの PDF を並べ、見た目の違う所を示す。

use std::sync::Arc;

use gpui::{
    AnimationExt as _, AnyElement, App, Context, Div, ImageSource, RenderImage, div, img,
    prelude::*, px, relative,
};
use te_core::compare::{self, Base, Counts, Mark, Page, Pair};

use super::Root;
use super::popup::{Body, Popup};
use crate::pdf::Pdf;
use crate::theme::alpha;
use crate::widgets::{glyph, icon_button, motion, segment, segments};

/// 対応づけに使う絵の幅と、違いを探す絵の幅、画面に出す絵の幅。
const SMALL: u32 = 96;
const FINE: u32 = 480;
const SHOWN: u32 = 760;

type Images = [Option<Arc<RenderImage>>; 2];

pub(super) struct Compare {
    base: Base,
    /// 途中で始め直したとき、前の結果を捨てるための番号。
    turn: usize,
    result: Option<Result<Compared, &'static str>>,
    /// 違うページの何番目を見ているか。
    at: usize,
    images: Images,
}

struct Compared {
    pdfs: [Pdf; 2],
    counts: [Option<Counts>; 2],
    /// 違うページの組と、違う所。
    different: Vec<(Pair, Vec<Mark>)>,
}

fn page(pdf: &Pdf, number: usize, width: u32) -> Option<Page> {
    let image = pdf.render(number, width).ok()?;
    Some(Page::from_colors(image.size(0).width.0 as usize, image.as_bytes(0)?))
}

/// 時間がかかるので、画面とは別のスレッドで呼ぶ。
fn work(
    old: Option<(Vec<u8>, Option<Counts>)>,
    new: Pdf,
    counts: Counts,
) -> Result<Compared, &'static str> {
    const FAILED: &str = "PDF を読めません";
    let (bytes, before) = old.ok_or("比べる PDF がありません")?;
    let old = Pdf::load(&bytes).map_err(|_| FAILED)?;
    let small = |pdf: &Pdf| {
        (0..pdf.pages.len()).map(|number| page(pdf, number, SMALL)).collect::<Option<Vec<_>>>()
    };
    let pairs = compare::align(&small(&old).ok_or(FAILED)?, &small(&new).ok_or(FAILED)?);
    let mut different = Vec::new();
    for pair in pairs {
        let marks = match pair {
            (Some(a), Some(b)) => {
                let (a, b) = (page(&old, a, FINE), page(&new, b, FINE));
                let marks = compare::marks(&a.ok_or(FAILED)?, &b.ok_or(FAILED)?);
                if marks.is_empty() {
                    continue;
                }
                marks
            }
            _ => Vec::new(),
        };
        different.push((pair, marks));
    }
    Ok(Compared { pdfs: [old, new], counts: [before, Some(counts)], different })
}

fn release(images: Images, cx: &mut App) {
    for image in images.into_iter().flatten() {
        cx.defer(move |cx| cx.drop_image(image, None));
    }
}

impl Compare {
    pub(super) fn release(&mut self, cx: &mut App) {
        release(std::mem::take(&mut self.images), cx);
    }
}

impl Root {
    /// 比べられる元。
    pub(super) fn bases(&self, cx: &App) -> Vec<(Base, &'static str)> {
        let model = self.model.read(cx);
        let Some(project) = model.project.as_ref().filter(|_| model.built.is_some()) else {
            return Vec::new();
        };
        let kept = |(base, _): &(Base, &str)| compare::is_kept(&project.folder, *base);
        Base::ALL.into_iter().filter(kept).collect()
    }

    pub fn show_compare(&mut self, cx: &mut Context<Self>) {
        let Some((base, _)) = self.bases(cx).first().copied() else { return };
        let body = Compare { base, turn: 0, result: None, at: 0, images: Images::default() };
        self.open_popup(Body::Compare(body), None, cx);
        self.widen(true, cx);
        self.start_compare(cx);
    }

    fn comparing(&mut self) -> Option<&mut Compare> {
        self.popups.iter_mut().find_map(|popup| match &mut popup.body {
            Body::Compare(compare) => Some(compare),
            _ => None,
        })
    }

    /// 比べ直す。終わるまでは、前の結果を出しておく。
    pub(super) fn start_compare(&mut self, cx: &mut Context<Self>) {
        let model = self.model.read(cx);
        let (Some(project), Some(built)) = (&model.project, &model.built) else { return };
        let (folder, pdf) = (project.folder.clone(), built.pdf.clone());
        let counts = Counts::of(&model.compiled);
        let Some(compare) = self.comparing() else { return };
        compare.turn += 1;
        let (turn, base) = (compare.turn, compare.base);
        let work =
            cx.background_spawn(async move { work(compare::kept(&folder, base), pdf, counts) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                let Some(compare) = this.comparing().filter(|c| c.turn == turn) else { return };
                compare.result = Some(result);
                compare.at = 0;
                this.load_pages(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// いま見ている組の絵を作る。
    fn load_pages(&mut self, cx: &mut Context<Self>) {
        let Some(compare) = self.comparing() else { return };
        compare.turn += 1;
        let turn = compare.turn;
        let Some(Ok(compared)) = &compare.result else { return };
        let Some((pair, _)) = compared.different.get(compare.at) else {
            let images = std::mem::take(&mut compare.images);
            return release(images, cx);
        };
        let ([old, new], (a, b)) = (compared.pdfs.clone(), *pair);
        let work = cx.background_spawn(async move {
            let render =
                |pdf: Pdf, page: Option<usize>| page.and_then(|page| pdf.render(page, SHOWN).ok());
            [render(old, a), render(new, b)]
        });
        cx.spawn(async move |this, cx| {
            let images = work.await;
            let _ = this.update(cx, |this, cx| {
                let Some(compare) = this.comparing().filter(|c| c.turn == turn) else { return };
                let old = std::mem::replace(&mut compare.images, images);
                release(old, cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub fn turn_compared(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(compare) = self.comparing() else { return };
        let Some(Ok(compared)) = &compare.result else { return };
        let last = compared.different.len().saturating_sub(1);
        let at = if forward { (compare.at + 1).min(last) } else { compare.at.saturating_sub(1) };
        if at != compare.at {
            compare.at = at;
            self.load_pages(cx);
        }
        cx.notify();
    }

    fn set_base(&mut self, base: Base, cx: &mut Context<Self>) {
        if let Some(compare) = self.comparing() {
            compare.base = base;
        }
        self.start_compare(cx);
    }

    /// 違うページの組。まだ比べている間は `None`。通し確認で使う。
    #[doc(hidden)]
    pub fn compared(&mut self) -> Option<Vec<Pair>> {
        let result = self.comparing()?.result.as_ref()?.as_ref().ok()?;
        Some(result.different.iter().map(|(pair, _)| *pair).collect())
    }

    pub(super) fn render_compare(
        &self,
        popup: &Popup,
        compare: &Compare,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme;
        let body = div().px(px(12.)).pb(px(8.)).flex().flex_col().gap(px(12.));
        let bases = self.bases(cx);
        let at = bases.iter().position(|(base, _)| *base == compare.base);
        let choices = bases.into_iter().enumerate().map(|(number, (base, name))| {
            segment(("base", number), name, base == compare.base, &theme).on_click(Self::act(
                popup,
                cx,
                move |this, _, cx| this.set_base(base, cx),
            ))
        });
        let choices: Vec<_> = choices.collect();
        let several = choices.len() > 1;
        let body = body
            .when(several, |d| d.child(div().flex().child(segments("bases", &theme, at, choices))));
        let compared = match &compare.result {
            None => return body.child(div().text_color(theme.sub).child("比べています")),
            Some(Err(message)) => return body.child(*message),
            Some(Ok(compared)) => compared,
        };

        let [old, new] = &compared.pdfs;
        let mut facts = vec![("ページ", old.pages.len(), new.pages.len())];
        if let [Some(old), Some(new)] = &compared.counts {
            facts.push(("はみ出し", old.overfull, new.overfull));
            facts.push(("見つからない参照", old.missing, new.missing));
        }
        let facts = facts.into_iter().map(|(name, old, new)| {
            let text = if old == new { format!("{new}") } else { format!("{old} → {new}") };
            div()
                .flex()
                .gap(px(8.))
                .child(div().text_color(theme.sub).child(name))
                .child(div().when(old != new, |d| d.text_color(theme.accent)).child(text))
        });
        let count = compared.different.len();
        let mut turn = |id, picture, label, forward| {
            icon_button(id, picture, label, false, &theme).on_click(Self::act(
                popup,
                cx,
                move |this, _, cx| this.turn_compared(forward, cx),
            ))
        };
        let pager = div()
            .flex()
            .items_center()
            .gap(px(4.))
            .child(turn("previous", glyph::LEFT, "前の違い", false))
            .child(format!("{} / {count}", compare.at + 1))
            .child(turn("next", glyph::RIGHT, "次の違い", true));
        let body = body.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(20.))
                .children(facts)
                .child(div().flex_1())
                .when(count > 0, |d| d.child(pager)),
        );
        let Some(((a, b), marks)) = compared.different.get(compare.at) else {
            return body.child("見た目の違うページはありません");
        };
        let side = |name: &'static str, page: Option<usize>, side: usize, color| -> AnyElement {
            let title = match page {
                Some(page) => format!("{name}の {} ページ", page + 1),
                None => format!("{name}にはありません"),
            };
            let size = page.map(|page| compared.pdfs[side].pages[page]);
            let ratio = size.map_or(0.707, |(width, height)| width / height);
            let marks = marks.iter().map(move |[x, y, width, height]| {
                div()
                    .absolute()
                    .left(relative(*x))
                    .top(relative(*y))
                    .w(relative(*width))
                    .h(relative(*height))
                    .rounded(px(3.))
                    .bg(color)
            });
            let sheet = div()
                .relative()
                .w_full()
                .aspect_ratio(ratio)
                .rounded(px(6.))
                .overflow_hidden()
                .bg(theme.ink(0.04))
                .children(compare.images[side].clone().filter(|_| page.is_some()).map(|image| {
                    let id = image.id.0;
                    div()
                        .size_full()
                        .child(img(ImageSource::Render(image)).size_full())
                        .children(marks)
                        .with_animation(("page", id), motion::ease(220), |d, part| d.opacity(part))
                }));
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(div().text_size(px(12.)).text_color(theme.sub).child(title))
                .child(sheet)
                .into_any_element()
        };
        body.child(
            div()
                .flex()
                .gap(px(12.))
                .child(side("前", *a, 0, alpha(theme.danger, 0.16)))
                .child(side("後", *b, 1, alpha(theme.accent, 0.18))),
        )
        .child(
            div()
                .text_size(px(12.))
                .text_color(theme.sub)
                .child("見た目の違いだけを示します。内容が正しいかは確かめてください"),
        )
    }
}
