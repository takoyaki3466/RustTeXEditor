//! 「新しい文書」の画面。空の文書かテンプレートを、選んだフォルダに置く。

use std::path::PathBuf;

use gpui::{
    AnyElement, Context, FocusHandle, Focusable, Role, ScrollHandle, Window, div, prelude::*, px,
};
use te_core::create::{self, BLANK_START};
use te_core::template::Package;

use super::Root;
use super::export::{centered, line, sheet};
use crate::widgets::{button, glyph, icon, link, source};

/// 文字の入力欄がないので、Enter をこの画面で受ける。
pub(super) const CONTEXT: &str = "Create";

pub struct Dialog {
    /// 使えるテンプレート。
    packages: Vec<Package>,
    /// 元にするテンプレート。なければ空の文書。
    chosen: Option<usize>,
    list: ScrollHandle,
    focus: FocusHandle,
    place: Option<PathBuf>,
    message: Option<String>,
}

impl Root {
    /// `key` のテンプレートを選んだ状態で出す。
    pub fn show_create(&mut self, key: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        if self.create.is_some() || self.export.is_some() {
            return;
        }
        let model = self.model.read(cx);
        let library = &model.library;
        let mut packages = library.list();
        packages.retain(|package| {
            package.is_approved()
                && !package.is_draft()
                && package.has_original()
                && !package.manifest.roots.is_empty()
                && !library.is_outdated(package)
        });
        let chosen = key.and_then(|key| packages.iter().position(|package| package.key() == key));
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.menu = None;
        self.create = Some(Dialog {
            packages,
            chosen,
            list: ScrollHandle::new(),
            focus,
            place: None,
            message: None,
        });
        self.choose_base(chosen, cx);
    }

    fn choose_base(&mut self, chosen: Option<usize>, cx: &mut Context<Self>) {
        if let Some(dialog) = &mut self.create {
            dialog.chosen = chosen;
            dialog.message = None;
            dialog.list.scroll_to_item(chosen.map_or(0, |number| number + 1));
        }
        cx.notify();
    }

    pub fn create_in(&mut self, place: PathBuf, cx: &mut Context<Self>) {
        if let Some(dialog) = &mut self.create {
            dialog.place = Some(place);
            dialog.message = None;
        }
        cx.notify();
    }

    pub fn close_create(&mut self, cx: &mut Context<Self>) {
        self.create = None;
        self.refocus = Some(self.editor.focus_handle(cx));
        cx.notify();
    }

    pub fn run_create(&mut self, cx: &mut Context<Self>) {
        if let Err(message) = self.try_create(cx)
            && let Some(dialog) = &mut self.create
        {
            dialog.message = Some(message);
        }
        cx.notify();
    }

    fn try_create(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        let Some(dialog) = &self.create else { return Ok(()) };
        let target = dialog.place.clone().ok_or("場所を選んでください")?;
        if !target.is_dir() {
            return Err("この場所は見つかりません".into());
        }
        // 開いている文書を保存できなければ、作らない。
        self.model.update(cx, |model, cx| {
            if model.project.is_none() || model.save(cx) {
                return Ok(());
            }
            Err(model.notice.clone().unwrap_or_else(|| "開いている文書を保存できません".into()))
        })?;
        let package = dialog.chosen.and_then(|number| dialog.packages.get(number));
        let made = match package {
            Some(package) => package.create_document(&target),
            None => create::blank(&target),
        };
        made.map_err(|error| {
            log::error!("文書を作れない: {error}");
            match error.raw_os_error() {
                Some(_) => "この場所には作れません".to_owned(),
                None => error.to_string(),
            }
        })?;
        let blank = package.is_none();
        self.close_create(cx);
        // すぐに書き始められるように、前に閉じたときの画面は戻さない。
        self.view.clear();
        self.model.update(cx, |model, cx| {
            // TeX が下のフォルダにあっても、作った設定が使われるように、フォルダを開く。
            model.open(&target, cx);
            // 開けなかったときは、前の文書のままになっている。
            let same = |project: &te_core::project::Project| {
                let opened = project.folder.canonicalize().ok();
                opened.is_some() && opened == target.canonicalize().ok()
            };
            if blank && model.project.as_ref().is_some_and(same) {
                model.show("main.tex", Some(BLANK_START..BLANK_START), cx);
            }
        });
        Ok(())
    }

    pub(super) fn render_create(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let dialog = self.create.as_ref()?;
        let theme = self.theme;
        let packages = &dialog.packages;
        let labels = packages.iter().map(|package| {
            let same = |other: &&Package| other.manifest.name == package.manifest.name;
            if packages.iter().filter(same).count() > 1 {
                super::versions::title(package)
            } else {
                package.manifest.name.clone()
            }
        });
        let bases = std::iter::once("空の文書".to_owned()).chain(labels).enumerate();
        let rows = bases.map(|(number, label)| {
            let chosen = number.checked_sub(1);
            let on = dialog.chosen == chosen;
            let hover = theme.ink(0.05);
            div()
                .id(("base", number))
                .role(Role::RadioButton)
                .aria_label(label.clone())
                .aria_selected(on)
                .flex_none()
                .h(px(34.))
                .px(px(12.))
                .rounded(px(9.))
                .flex()
                .items_center()
                .gap(px(10.))
                .cursor_pointer()
                .map(|d| if on { d.bg(theme.ink(0.08)) } else { d.hover(move |s| s.bg(hover)) })
                .child(div().flex_1().min_w_0().truncate().child(label))
                .when(on, |d| d.child(icon(glyph::CHECK, 12.).text_color(theme.accent)))
                .on_click(cx.listener(move |this, _, _, cx| this.choose_base(chosen, cx)))
        });
        let place = dialog.place.as_ref().map(|place| source(place.display().to_string()));
        let card = sheet(
            "create",
            "新しい文書",
            &theme,
            cx.listener(|this, _, _, cx| {
                this.close_create(cx);
            }),
        )
        .key_context(CONTEXT)
        .track_focus(&dialog.focus)
        .child(
            div()
                .id("bases")
                .role(Role::RadioGroup)
                .aria_label("元にするもの")
                .max_h(px(240.))
                .overflow_y_scroll()
                .track_scroll(&dialog.list)
                .p(px(4.))
                .rounded(px(12.))
                .bg(theme.ink(0.03))
                .flex()
                .flex_col()
                .gap(px(2.))
                .children(rows),
        )
        .child(div().h(px(12.)))
        .child(line("場所").child(div().flex_1().min_w_0().truncate().children(place)).child(
            link("create-place", "選ぶ", &theme).on_click(cx.listener(|this, _, _, cx| {
                this.pick(true, cx, |this, path, cx| this.create_in(path, cx));
            })),
        ))
        .child(
            div()
                .pt(px(18.))
                .flex()
                .items_center()
                .gap(px(16.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(theme.danger)
                        .children(dialog.message.clone().map(source)),
                )
                .child(
                    button("run-create", "文書を作る", true, &theme)
                        .min_w(px(112.))
                        .h(px(36.))
                        .on_click(cx.listener(|this, _, _, cx| this.run_create(cx))),
                ),
        );
        Some(centered("create-in", card))
    }
}

/// 通し確認から、画面の状態を見て操作するためのもの。
#[doc(hidden)]
impl Root {
    pub fn is_creating(&self) -> bool {
        self.create.is_some()
    }

    /// 文書名のメニューの項目を選ぶ。
    pub fn run_menu(&mut self, label: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_menu(cx);
        let items = self.menu.take().expect("メニューが出ない").1;
        let item = items.iter().find(|item| item.label == label);
        let run = item.unwrap_or_else(|| panic!("メニューにない：{label}")).run.clone();
        run(self, window, cx);
    }

    pub fn create_message(&self) -> Option<&str> {
        self.create.as_ref()?.message.as_deref()
    }

    /// 元にするものを名前で選ぶ。`None` は空の文書。
    pub fn base_create(&mut self, name: Option<&str>, cx: &mut Context<Self>) {
        let Some(dialog) = &self.create else { return };
        let chosen = name.map(|name| {
            let found = dialog.packages.iter().position(|package| package.manifest.name == name);
            found.unwrap_or_else(|| panic!("選べない：{name}"))
        });
        self.choose_base(chosen, cx);
    }

    /// 選んでいるテンプレートの名前。
    pub fn created_from(&self) -> Option<&str> {
        let dialog = self.create.as_ref()?;
        Some(&dialog.packages.get(dialog.chosen?)?.manifest.name)
    }
}
