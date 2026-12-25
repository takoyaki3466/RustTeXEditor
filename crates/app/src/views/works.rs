//! 参考文献の一覧。選んだものを、カーソルの位置で引用する。

use gpui::{App, Context, Div, Role, Window, div, prelude::*, px};
use te_core::bibliography::{self, Record, Style};
use te_core::document::Edit;
use te_core::encoding::{self, Detected};
use te_core::index::Span;
use te_core::insert::{self, Shape};
use te_core::project::RelationKind;
use te_core::rules::Action;

use super::form::{Edits, Task};
use super::popup::{Body, Popup};
use super::{PAGE, Root};
use crate::model::Model;
use crate::widgets::{button, glyph, icon, link, source};

pub(super) struct Works {
    /// 選んだ順。この順で引用する。
    picked: Vec<String>,
    /// `.bib` から読んだもの。
    records: Vec<Record>,
}

/// 一覧の1行。
pub(super) struct Work {
    pub(super) key: String,
    pub(super) text: String,
    /// `\bibitem` の場所。`.bib` のものにはない。
    pub(super) place: Option<(String, Span)>,
    used: bool,
}

/// `\bibitem` で書いた文献を、読み込む順に。
pub(super) fn listed(model: &Model) -> Vec<Work> {
    let Some(project) = &model.project else { return Vec::new() };
    let paths = project.reachable();
    let indexes: Vec<_> =
        paths.iter().filter_map(|path| Some((path, project.index(path)?))).collect();
    let used = |key: &str| {
        let all = indexes.iter().flat_map(|(_, index)| &index.citations);
        all.into_iter().any(|citation| citation.name == key || citation.name == "*")
    };
    let mut found = Vec::new();
    for (path, index) in &indexes {
        let Some(document) = project.document(path) else { continue };
        let text = document.text();
        found.extend(bibliography::items(text, index).into_iter().map(|item| Work {
            text: bibliography::plain(&text[item.body.clone()]),
            used: used(&item.key),
            key: item.key,
            place: Some(((*path).clone(), item.span)),
        }));
    }
    found
}

/// 文書にある文献と同じ書き方。
pub(super) fn style_of(model: &Model) -> Style {
    let Some(project) = &model.project else { return bibliography::style([].into_iter(), None) };
    let mut bodies = Vec::new();
    for path in project.reachable() {
        let (Some(document), Some(index)) = (project.document(&path), project.index(&path)) else {
            continue;
        };
        let text = document.text();
        let items = bibliography::items(text, &index);
        bodies.extend(items.into_iter().map(|item| text[item.body].to_owned()));
    }
    bibliography::style(bodies.iter().map(String::as_str), model.punctuation())
}

/// 引用に使う命令。テンプレートに決まりがあれば、それを使う。
pub(super) fn cite(model: &Model) -> String {
    let ruled = model.profile.active(&model.facts).find_map(|rule| match &rule.action {
        Action::Reference { command, .. } if command.contains("cite") => Some(command.clone()),
        _ => None,
    });
    ruled.unwrap_or_else(|| "cite".to_owned())
}

/// 文書が読む `.bib` の中身。
fn records(model: &Model) -> Vec<Record> {
    let Some(project) = &model.project else { return Vec::new() };
    let mut paths: Vec<String> = project
        .reachable()
        .iter()
        .flat_map(|path| project.relations_of(path))
        .filter(|relation| relation.kind == RelationKind::Bibliography)
        .filter_map(|relation| relation.target)
        .filter(|path| path.ends_with(".bib"))
        .collect();
    paths.dedup();
    let read = |path: &String| {
        // 保存していない変更も見せる。
        if let Some(document) = project.document(path) {
            return Some(bibliography::records(document.text()));
        }
        let bytes = std::fs::read(project.folder.join(path)).ok()?;
        let encoding = match encoding::detect(&bytes) {
            Detected::Certain(encoding) => encoding,
            Detected::Ambiguous(found) => *found.first()?,
            Detected::Unknown => return None,
        };
        Some(bibliography::records(&encoding.decode(&bytes)?))
    };
    paths.iter().filter_map(read).flatten().collect()
}

impl Root {
    pub(super) fn show_works(&mut self, cx: &mut Context<Self>) {
        let records = records(self.model.read(cx));
        self.open_popup(Body::Works(Works { picked: Vec::new(), records }), None, cx);
    }

    pub(super) fn cite_edits(&self, works: &Works, cx: &App) -> Result<Edits, String> {
        let model = self.model.read(cx);
        let project = model.project.as_ref().ok_or("文書がありません")?;
        let file = &model.current;
        let (document, index) =
            project.document(file).zip(project.index(file)).ok_or("文書がありません")?;
        if works.picked.is_empty() {
            return Err("引用する文献を選んでください".into());
        }
        insert::check(document, &index, model.cursor, Shape::Reference)?;
        let text = format!("\\{}{{{}}}", cite(model), works.picked.join(","));
        Ok(Edits::from([(file.clone(), vec![Edit::insert(model.cursor, text)])]))
    }

    pub fn pick_work(&mut self, key: &str, cx: &mut Context<Self>) {
        if let Some(popup) = self.active_mut()
            && let Body::Works(works) = &mut popup.body
        {
            popup.message = None;
            match works.picked.iter().position(|picked| picked == key) {
                Some(at) => _ = works.picked.remove(at),
                None => works.picked.push(key.to_owned()),
            }
        }
        cx.notify();
    }

    pub fn edit_work(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let model = self.model.read(cx);
        let work = listed(model).into_iter().find(|work| work.key == key);
        if let Some(place) = work.and_then(|work| work.place) {
            self.work_form(place, window, cx);
        }
    }

    pub(super) fn render_works(&self, popup: &Popup, works: &Works, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let mut all = listed(self.model.read(cx));
        all.extend(works.records.iter().map(|record| Work {
            key: record.key.clone(),
            text: record.text.clone(),
            place: None,
            used: true,
        }));
        let count = all.len();
        let hover = theme.ink(0.05);
        let rows: Vec<_> = all
            .into_iter()
            .take(popup.limit)
            .enumerate()
            .map(|(number, work)| {
                let on = works.picked.contains(&work.key);
                let (key, edited) = (work.key.clone(), work.key.clone());
                let mark = div()
                    .flex_none()
                    .mt(px(2.))
                    .size(px(18.))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(on, |d| {
                        d.bg(theme.accent).child(icon(glyph::CHECK, 9.).text_color(gpui::white()))
                    })
                    .when(!on, |d| d.bg(theme.ink(0.08)));
                div()
                    .id(("work", number))
                    .role(Role::CheckBox)
                    .aria_label(work.key.clone())
                    .aria_selected(on)
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(10.))
                    .flex()
                    .gap(px(12.))
                    .cursor_pointer()
                    .hover(move |style| style.bg(hover))
                    .child(mark)
                    .child(
                        div().flex_1().min_w_0().child(source(work.text)).child(
                            div()
                                .flex()
                                .gap(px(12.))
                                .text_size(px(12.))
                                .text_color(theme.sub)
                                .child(source(work.key))
                                .when(!work.used, |d| d.child("引用されていません")),
                        ),
                    )
                    .when(work.place.is_some(), |d| {
                        d.child(div().flex_none().child(
                            link(("edit-work", number), "編集", &theme).on_click(Self::act(
                                popup,
                                cx,
                                move |this, window, cx| {
                                    cx.stop_propagation();
                                    this.edit_work(&edited, window, cx);
                                },
                            )),
                        ))
                    })
                    .on_click(Self::act(popup, cx, move |this, _, cx| this.pick_work(&key, cx)))
            })
            .collect();
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .when(count == 0, |d| {
                d.child(div().px(px(12.)).text_color(theme.sub).child("文献はまだありません"))
            })
            .child(div().flex().flex_col().children(rows))
            .when(count > popup.limit.max(PAGE), |d| d.child(self.more(popup, cx)))
            .child(
                self.footer(popup)
                    .child(link("add-work", "文献を追加", &theme).on_click(Self::act(
                        popup,
                        cx,
                        |this, window, cx| this.new_form(Task::AddWork, window, cx),
                    )))
                    .when(count > 0, |d| {
                        d.child(button("cite", "引用を入れる", false, &theme).on_click(Self::act(
                            popup,
                            cx,
                            |this, _, cx| this.submit(cx),
                        )))
                    }),
            )
    }
}
