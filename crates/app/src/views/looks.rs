//! 編集の見た目。TeX を動かさずに画面で描くので、入力のたびに変わる。数字の大きさは目安。

use std::io::Read;
use std::ops::Range;
use std::path::{Path, PathBuf};

use gpui::{AnyElement, App, Div, ObjectFit, div, prelude::*, px};
use te_core::bibliography::plain;
use te_core::code::{self, Style};
use te_core::figure::{self, Size};
use te_core::fixes;
use te_core::index::{Index, is_tabular};
use te_core::table::{self, Align, Look};

use super::form::{Form, LOOKS, Task, lines_of, number};
use super::popup::Popup;
use super::works;
use super::{Root, columns};
use crate::editor::FONT;
use crate::widgets::source;

const HEIGHT: f32 = 160.;
/// 紙の中の、本文の幅。
const LINE: f32 = 312.;
/// 題を除いた、中身の高さ。
const ROOM: f32 = 114.;
/// A4 の本文の幅の目安（cm）。
const PAPER: f32 = 16.;
/// 中身を調べるために読む長さ。
const HEAD: u64 = 256 * 1024;

fn head_of(path: &Path) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    std::fs::File::open(path).ok()?.take(HEAD).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

/// 紙に見立てた面。題は、上か下に置く。
fn paper(kind: &str, caption: Option<&str>, above: bool, body: impl IntoElement) -> AnyElement {
    let caption = caption.map(|caption| {
        div()
            .flex_none()
            .max_w(px(LINE))
            .truncate()
            .text_size(px(11.))
            .child(source(format!("{kind}　{caption}")))
            .into_any_element()
    });
    let mut parts = vec![body.into_any_element()];
    if let Some(caption) = caption {
        parts.insert(if above { 0 } else { 1 }, caption);
    }
    div()
        .h(px(HEIGHT))
        .mx(px(12.))
        .flex_none()
        .overflow_hidden()
        .rounded(px(8.))
        // 紙の色なので、暗い配色でも白いまま。
        .bg(gpui::white())
        .text_color(gpui::black())
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .children(parts)
        .into_any_element()
}

/// 本文の幅の枠に、指定した幅で画像を置く。
fn picture(path: Option<PathBuf>, width: impl FnOnce(Option<(u32, u32)>) -> f32) -> Div {
    let pixels = path.as_deref().and_then(head_of).and_then(|bytes| figure::pixels(&bytes));
    let ratio = width(pixels).clamp(0.02, 1.2);
    let aspect = pixels.map_or(0.6, |(w, h)| h as f32 / w.max(1) as f32);
    let (wide, high) = (LINE * ratio, LINE * ratio * aspect);
    let scale = (ROOM / high).min(1.);
    let shown = path.filter(|_| pixels.is_some());
    div().w(px(LINE * scale)).flex().flex_none().justify_center().bg(gpui::rgb(0xf0f0f3)).child(
        div()
            .flex_none()
            .w(px(wide * scale))
            .h(px(high * scale))
            .bg(gpui::rgb(0xd9d9df))
            .children(shown.map(|path| gpui::img(path).size_full().object_fit(ObjectFit::Fill))),
    )
}

fn grid(look: &Look) -> Div {
    const LETTER: f32 = 5.6;
    const HIGH: f32 = 18.;
    let count = look.bars.len().saturating_sub(1);
    let mut widths = vec![2_usize; count];
    for row in &look.rows {
        let mut at = 0;
        for cell in row {
            if cell.columns == 1 && at < count {
                widths[at] = widths[at].max(columns(&cell.text));
            }
            at += cell.columns;
        }
    }
    let natural: Vec<f32> = widths.iter().map(|count| *count as f32 * LETTER + 12.).collect();
    let scale = (LINE / natural.iter().sum::<f32>()).min(1.);
    let most = (ROOM / HIGH) as usize;
    let cut = look.rows.len() > most;
    let line = |ends: &[Range<usize>], at: usize| ends.iter().filter(|r| r.contains(&at)).count();
    let black = gpui::black();
    let rows = look.rows.iter().take(if cut { most - 1 } else { most }).enumerate();
    let rows = rows.map(|(number, row)| {
        let mut at = 0;
        div().flex().flex_none().h(px(HIGH)).children(row.iter().map(|cell| {
            let from = at;
            at = (at + cell.columns).min(count);
            let width: f32 = natural.get(from..at).map_or(0., |all| all.iter().sum()) * scale;
            let top = line(&look.rules[number].0, from);
            let last = !cut && number + 1 == look.rows.len();
            let bottom = if last { line(&look.rules[number + 1].0, from) } else { 0 };
            let right = if at == count { look.bars[count] } else { 0 };
            div()
                .flex_none()
                .w(px(width))
                .h_full()
                .px(px(3.))
                .flex()
                .items_center()
                .border_color(black)
                .when(top > 0, |d| d.border_t(px(top.min(2) as f32)))
                .when(bottom > 0, |d| d.border_b(px(bottom.min(2) as f32)))
                .when(look.bars.get(from).is_some_and(|n| *n > 0), |d| d.border_l_1())
                .when(right > 0, |d| d.border_r_1())
                .map(|d| match cell.align {
                    Align::Left => d.justify_start(),
                    Align::Center => d.justify_center(),
                    Align::Right => d.justify_end(),
                })
                .child(div().min_w_0().truncate().child(source(cell.text.clone())))
        }))
    });
    div()
        .flex()
        .flex_col()
        .flex_none()
        .text_size(px(10.5))
        .children(rows)
        .when(cut, |d| d.child(div().h(px(HIGH)).flex().justify_center().child("⋯")))
}

fn listing(text: &str, first: usize, style: &Style) -> Div {
    let lines = text.lines().take(8).enumerate().map(|(number, line)| {
        div()
            .flex()
            .flex_none()
            .gap(px(8.))
            .when(style.numbers, |d| {
                d.child(
                    div()
                        .flex_none()
                        .w(px(22.))
                        .flex()
                        .justify_end()
                        .text_size(px(8.))
                        .child((first + number).to_string()),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .when(!style.wrap, |d| d.whitespace_nowrap().overflow_hidden())
                    .child(source(line.replace('\t', "    "))),
            )
    });
    div()
        .w(px(LINE))
        .max_h(px(ROOM + 8.))
        .overflow_hidden()
        .p(px(5.))
        .when(style.frame, |d| d.border_1().border_color(gpui::black()))
        .flex()
        .flex_col()
        .font_family(FONT)
        .text_size(px(10.))
        .line_height(px(13.))
        .children(lines)
}

impl Root {
    /// 入力欄の上に出す見た目。描けないものには出さない。
    pub(super) fn form_look(&self, popup: &Popup, form: &Form, cx: &App) -> Option<AnyElement> {
        let model = self.model.read(cx);
        let project = model.project.as_ref()?;
        let above =
            |kind, default| fixes::caption_above(&model.profile, &model.facts, kind, default);
        let caption = form.text("caption", cx);
        match form.task {
            Task::Figure => {
                let path = form.text("file", cx);
                let path = (!path.is_empty()).then(|| project.folder.join(path));
                let share = number(&form.text("width", cx)).unwrap_or(80.) / 100.;
                Some(paper("図", Some(&caption), above("figure", false), picture(path, |_| share)))
            }
            Task::Table => {
                let count =
                    |key| number(&form.text(key, cx)).map_or(1, |n| (n as usize).clamp(1, 50));
                let (rows, columns) = (count("rows"), count("columns"));
                let cell = table::LookCell { text: " ".into(), align: Align::Center, columns: 1 };
                let rule = table::Rule(std::iter::once(0..columns).collect());
                let look = Look {
                    bars: vec![1; columns + 1],
                    rules: vec![rule; rows + 1],
                    rows: vec![vec![cell; columns]; rows],
                };
                Some(paper("表", Some(&caption), above("table", true), grid(&look)))
            }
            Task::Code => {
                let path = form.text("file", cx);
                let lines = lines_of(&form.text("lines", cx)).ok().flatten();
                let look =
                    self.code_look(form, &path, lines.map(|l| (*l.start(), *l.end())), cx)?;
                let caption = (!caption.is_empty()).then_some(caption.as_str());
                Some(paper("図", caption, above("figure", false), look))
            }
            Task::EditCode => {
                let (file, span) = self.target_of(popup, cx)?;
                let (document, index) = (project.document(&file)?, project.index(&file)?);
                let call = index.inputs.iter().find(|call| call.span == span)?;
                let path = &document.text()[call.required(0)?.span.clone()];
                let option = call.optional().map_or("", |o| &document.text()[o.span.clone()]);
                let value = |name: &str| {
                    option.split(',').find_map(|part| {
                        let (key, value) = part.split_once('=')?;
                        (key.trim() == name).then(|| value.trim().parse().ok())?
                    })
                };
                let first = value("firstline").unwrap_or(1);
                let lines = (first, value("lastline").unwrap_or(usize::MAX));
                Some(paper("図", None, false, self.code_look(form, path, Some(lines), cx)?))
            }
            Task::EditFloat => {
                let (file, span) = self.target_of(popup, cx)?;
                let (document, index) = (project.document(&file)?, project.index(&file)?);
                self.float_look(form, document.text(), &index, &span, cx)
            }
            Task::AddWork | Task::EditWork => {
                let known = works::listed(model);
                let (number, text) = if form.task == Task::AddWork {
                    (known.len(), self.work_text(form, cx))
                } else {
                    let target = self.target_of(popup, cx)?;
                    let same = |work: &works::Work| {
                        work.place.as_ref().is_some_and(|(file, span)| {
                            *file == target.0 && span.start == target.1.start
                        })
                    };
                    (known.iter().position(same)?, form.text("body", cx))
                };
                let line = div()
                    .w(px(LINE))
                    .flex()
                    .gap(px(6.))
                    .text_size(px(11.))
                    .child(div().flex_none().child(format!("[{}]", number + 1)))
                    .child(div().flex_1().min_w_0().child(source(plain(&text))));
                Some(paper("", None, false, line))
            }
            _ => None,
        }
    }

    fn code_look(
        &self,
        form: &Form,
        path: &str,
        lines: Option<(usize, usize)>,
        cx: &App,
    ) -> Option<Div> {
        let project = self.model.read(cx).project.as_ref()?;
        let bytes = head_of(&project.folder.join(te_core::project::join("", path)?))?;
        let text = String::from_utf8_lossy(&bytes);
        let (first, last) = lines.unwrap_or((1, usize::MAX));
        let count = last.saturating_sub(first).saturating_add(1).min(8);
        let chosen: Vec<&str> = text.lines().skip(first - 1).take(count).collect();
        let style = if form.choice("style") == 1 {
            Style {
                look: LOOKS[form.choice("look").min(LOOKS.len() - 1)].0,
                numbers: form.choice("numbers") == 1,
                frame: form.choice("frame") == 1,
                ..Style::default()
            }
        } else {
            let files: Vec<_> = project
                .reachable()
                .into_iter()
                .filter_map(|path| Some((project.document(&path)?.text(), project.index(&path)?)))
                .collect();
            code::document_style(files.iter().map(|(text, index)| (*text, &**index)))
        };
        Some(listing(&chosen.join("\n"), first, &style))
    }

    fn float_look(
        &self,
        form: &Form,
        text: &str,
        index: &Index,
        span: &Range<usize>,
        cx: &App,
    ) -> Option<AnyElement> {
        let project = self.model.read(cx).project.as_ref()?;
        let inside = |inner: &Range<usize>| span.start <= inner.start && inner.end <= span.end;
        let caption = form.text("caption", cx);
        let title = index.captions.iter().find(|call| inside(&call.span));
        let above = |content: usize| title.is_some_and(|call| call.span.start < content);
        let caption = title.is_some().then_some(caption.as_str());
        if let Some(image) = index.images.iter().find(|call| inside(&call.span)) {
            let written = &text[image.required(0)?.span.clone()];
            let known = project.relations_of(&self.model.read(cx).current);
            let target = known.iter().find(|r| image.span.contains(&r.span.start));
            let path = target.and_then(|r| r.target.clone()).unwrap_or(written.to_owned());
            let value = number(&form.text("size", cx)).filter(|value| *value > 0.);
            let size = value.map(|value| match form.choice("unit") {
                0 => Size::Relative(value / 100.),
                1 => Size::Centimeters(value),
                _ => Size::Scale(value / 100.),
            });
            let size = size.or(figure::size(text, image));
            let width = |pixels: Option<(u32, u32)>| {
                // 寸法のない画像は、1画素を 1/72 インチとして組まれる。
                let natural = pixels.map_or(1., |(w, _)| w as f32 / 72. * 2.54 / PAPER);
                match size {
                    Some(Size::Relative(share)) => share,
                    Some(Size::Centimeters(length)) => length / PAPER,
                    Some(Size::Scale(scale)) => natural * scale,
                    None => natural,
                }
            };
            let body = picture(Some(project.folder.join(path)), width);
            return Some(paper("図", caption, above(image.span.start), body));
        }
        let number = (0..index.environments.len()).find(|number| {
            let environment = &index.environments[*number];
            is_tabular(&environment.name) && inside(&environment.span)
        })?;
        let table = table::read(text, index, number);
        let body = grid(&look_of(text, index, &table)?);
        Some(paper("表", caption, above(table.span.start), body))
    }

    /// 編集中の表の見た目。題は、ソースのものを出す。
    pub(super) fn grid_look(&self, popup: &Popup, look: &Look, cx: &App) -> AnyElement {
        let caption = (|| {
            let (file, span) = self.target_of(popup, cx)?;
            let project = self.model.read(cx).project.as_ref()?;
            let (document, index) = (project.document(&file)?, project.index(&file)?);
            let number = index.environments.iter().position(|e| e.span == span)?;
            let float = index.environments[number].parent?;
            let call = index.captions.iter().find(|call| call.environment == Some(float))?;
            let text = document.text()[call.required(0)?.span.clone()].to_owned();
            Some((text, call.span.start < span.start))
        })();
        let above = caption.as_ref().is_some_and(|(_, above)| *above);
        paper("表", caption.as_ref().map(|(text, _)| text.as_str()), above, grid(look))
    }
}

pub(super) fn look_of(text: &str, index: &Index, table: &table::Table) -> Option<Look> {
    if !table.is_editable() || table.rows.is_empty() {
        return None;
    }
    let arguments = &index.environments[table.environment].arguments;
    let spec = arguments.iter().rfind(|argument| !argument.optional)?;
    Some(table.look(text, &spec.span))
}
