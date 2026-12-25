//! 書きかけの数式だけを組んで、絵にする。文書のプリアンブルを使い、写しのフォルダで組む。

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{AppContext, Context, RenderImage, Task};
use te_core::chart::{self, Area};
use te_core::engine::{self, Job, Toolchain};
use te_core::live;
use te_core::symbols::is_loaded;

use crate::model::Model;
use crate::pdf::Pdf;

/// 組むためだけのファイルの名前。
const NAME: &str = "te-formula";
/// 覚えておく絵の数。
const KEPT: usize = 40;
/// 実際の大きさに対する、画面での大きさと、絵の細かさ。
const SCALE: f32 = 1.5;
const FINE: f32 = 2.;

#[derive(Clone)]
pub struct Picture {
    pub image: Arc<RenderImage>,
    /// 画面での大きさ。
    pub size: (f32, f32),
}

/// 組むもの。同じなら、もう一度組まない。
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Sample {
    text: String,
    encoded: Vec<u8>,
}

#[derive(Default)]
pub(crate) struct Typesetting {
    /// 組めなかったものは `None`。
    done: Vec<(Sample, Option<Picture>)>,
    running: Option<(Arc<AtomicBool>, Task<()>)>,
    /// 自動の更新が止まるのを待っている。その間は、更新を始めさせない。
    wanted: bool,
    /// 測った本文の大きさと、そのときのプリアンブル。
    area: Option<(String, Area)>,
}

impl Typesetting {
    /// 数式を先に組むか。
    pub(crate) fn comes_first(&self) -> bool {
        self.wanted || self.running.is_some()
    }
}

impl Model {
    /// 数式だけの文書。プリアンブルを使えなければ `None`。
    pub(crate) fn sample(&self, formula: &str, packages: &[&str]) -> Option<Sample> {
        let project = self.project.as_ref()?;
        if project.reads_outside() || self.live.is_too_large() {
            return None;
        }
        let root = project.document(project.root()?)?;
        let (head, _) = root.text().split_once("\\begin{document}")?;
        let mut text = head.to_owned();
        for package in packages.iter().filter(|name| !is_loaded(&self.facts.packages, name)) {
            text += &format!("\\usepackage{{{package}}}\n");
        }
        text += "\\begin{document}\n\\pagestyle{empty}\\thispagestyle{empty}\n";
        text += chart::MEASURE;
        text += "%\n";
        text += formula;
        text += "\n\\end{document}\n";
        let document = te_core::document::Document::new(
            text.clone(),
            root.encoding(),
            root.verbatim().clone(),
        );
        Some(Sample { encoded: document.to_bytes().ok()?, text })
    }

    fn head(&self) -> Option<&str> {
        let project = self.project.as_ref()?;
        let root = project.document(project.root()?)?;
        root.text().split_once("\\begin{document}").map(|(head, _)| head)
    }

    /// いまのプリアンブルで測った、本文の大きさ。
    pub(crate) fn area(&self) -> Option<Area> {
        let (head, area) = self.typesetting.area.as_ref()?;
        (self.head() == Some(head)).then_some(*area)
    }

    /// 本文の大きさを測る。ほかのものを組んでいて、待つ必要があれば偽を返す。
    pub(crate) fn measure(&mut self, cx: &mut Context<Self>) -> bool {
        if self.area().is_some() {
            self.give_up(cx);
            return true;
        }
        match self.sample("\\mbox{}", &[]) {
            // 前に試して測れなかった。
            Some(sample) if self.picture(&sample).is_none() => self.typeset(sample, cx),
            _ => true,
        }
    }

    /// 前に組んだ絵。組めなかったものは `Some(None)`。
    pub(crate) fn picture(&self, sample: &Sample) -> Option<Option<Picture>> {
        self.typesetting.done.iter().find(|(known, _)| known == sample).map(|found| found.1.clone())
    }

    /// 組み始める。ほかのものを組んでいて、待つ必要があれば偽を返す。
    pub(crate) fn typeset(&mut self, sample: Sample, cx: &mut Context<Self>) -> bool {
        if self.typesetting.running.is_some() || !self.give_way() {
            self.typesetting.wanted = true;
            return false;
        }
        self.typesetting.wanted = false;
        let Ok(job) = self.job() else {
            self.keep(sample, None);
            cx.notify();
            return true;
        };
        let Some(project) = &self.project else { return true };
        let texts = project
            .files
            .iter()
            .filter_map(|(path, file)| Some((path.clone(), file.document.to_bytes().ok()?)));
        let mut texts: BTreeMap<String, Vec<u8>> = texts.collect();
        let name = match job.root.rsplit_once('/') {
            Some((folder, _)) => format!("{folder}/{NAME}.tex"),
            None => format!("{NAME}.tex"),
        };
        texts.insert(name.clone(), sample.encoded.clone());
        let cancel = Arc::new(AtomicBool::new(false));
        let (stop, tex) = (cancel.clone(), self.settings.tex.clone());
        let head = self.head().map(str::to_owned);
        let work = cx.background_spawn(async move {
            let folder = live::copy(&job.folder, &job.root, &texts).ok()?;
            let tools = Toolchain::detect(tex.as_deref());
            let job = Job { folder, root: name, tools, quick: true, ..job };
            let made = engine::run(&job, &stop).ok()?;
            let failed = made.log.lines().any(|line| line.starts_with("! "));
            let pdf = made.pdf.filter(|_| !failed);
            let picture = pdf.and_then(|path| draw(&std::fs::read(path).ok()?));
            Some((picture, chart::measured(&made.log)))
        });
        let task = cx.spawn(async move |this, cx| {
            let (picture, area) = work.await.unwrap_or_default();
            let _ = this.update(cx, |this, cx| {
                this.typesetting.running = None;
                this.keep(sample, picture);
                if let Some((head, area)) = head.zip(area) {
                    this.typesetting.area = Some((head, area));
                    this.check();
                }
                this.resume(cx);
                cx.notify();
            });
        });
        self.typesetting.running = Some((cancel, task));
        true
    }

    /// 待っていたものが要らなくなったので、止めていた更新を進める。
    pub(crate) fn give_up(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.typesetting.wanted) && self.typesetting.running.is_none() {
            self.resume(cx);
        }
    }

    fn keep(&mut self, sample: Sample, picture: Option<Picture>) {
        self.typesetting.done.push((sample, picture));
        if self.typesetting.done.len() > KEPT {
            self.typesetting.done.remove(0);
        }
    }

    /// 数式の画面を閉じたので、組むのをやめる。
    pub(crate) fn stop_typesetting(&mut self, cx: &mut Context<Self>) {
        self.typesetting.wanted = false;
        if let Some((cancel, _)) = self.typesetting.running.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        self.resume(cx);
    }
}

/// 1ページ目の、余白を除いた所。
fn draw(bytes: &[u8]) -> Option<Picture> {
    let pdf = Pdf::load(bytes).ok()?;
    let width = pdf.pages.first()?.0;
    let whole = pdf.bitmap(0, (width * SCALE * FINE) as u32).ok()?;
    let trimmed = trim(&whole)?;
    let size = (trimmed.width() as f32 / FINE, trimmed.height() as f32 / FINE);
    let image = Arc::new(RenderImage::new([image::Frame::new(trimmed)]));
    Some(Picture { image, size })
}

fn trim(whole: &image::RgbaImage) -> Option<image::RgbaImage> {
    let (mut left, mut top, mut right, mut bottom) = (u32::MAX, u32::MAX, 0, 0);
    for (x, y, pixel) in whole.enumerate_pixels() {
        if pixel.0[..3].iter().any(|part| *part < 235) {
            (left, top) = (left.min(x), top.min(y));
            (right, bottom) = (right.max(x), bottom.max(y));
        }
    }
    if left > right {
        return None;
    }
    const EDGE: u32 = 4;
    let (left, top) = (left.saturating_sub(EDGE), top.saturating_sub(EDGE));
    let (right, bottom) =
        ((right + EDGE).min(whole.width() - 1), (bottom + EDGE).min(whole.height() - 1));
    let (width, height) = (right - left + 1, bottom - top + 1);
    Some(image::imageops::crop_imm(whole, left, top, width, height).to_image())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn margins_are_trimmed() {
        let mut page = image::RgbaImage::from_pixel(100, 80, image::Rgba([255; 4]));
        assert!(trim(&page).is_none());
        for x in 40..60 {
            page.put_pixel(x, 30, image::Rgba([0, 0, 0, 255]));
        }
        let trimmed = trim(&page).unwrap();
        assert_eq!((trimmed.width(), trimmed.height()), (28, 9));
    }
}
