//! 「新しい文書」の画面。空の文書かテンプレートから、新しいフォルダに作る。

use std::path::PathBuf;

use gpui::{
    AnyElement, Context, Entity, Focusable, PathPromptOptions, Role, ScrollHandle, Subscription,
    Window, div, prelude::*, px,
};
use te_core::create::{self, BLANK_START};
use te_core::template::Package;

use super::Root;
use super::export::{centered, line, sheet};
use crate::input::{Changed, TextInput};
use crate::system;
use crate::widgets::{button, glyph, icon, input_box, link, source};

pub struct Dialog {
    /// 使えるテンプレート。
    packages: Vec<Package>,
    /// 元にするテンプレート。なければ空の文書。
    chosen: Option<usize>,
    list: ScrollHandle,
    name: Entity<TextInput>,
    /// こちらで入れた名前。書き換えられていたら、もう変えない。
    suggested: String,
    place: PathBuf,
    message: Option<String>,
    _changes: Subscription,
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
        let place = model.settings.place.clone().filter(|place| place.is_dir());
        let chosen = key.and_then(|key| packages.iter().position(|package| package.key() == key));
        let name = cx.new(|cx| TextInput::new("", cx));
        window.focus(&name.focus_handle(cx), cx);
        let changes = cx.subscribe(&name, |this, _, _: &Changed, cx| {
            if let Some(dialog) = &mut this.create {
                dialog.message = None;
            }
            cx.notify();
        });
        self.menu = None;
        self.create = Some(Dialog {
            packages,
            chosen,
            list: ScrollHandle::new(),
            name,
            suggested: String::new(),
            place: place.unwrap_or_else(system::documents),
            message: None,
            _changes: changes,
        });
        self.suggest_name(window, cx);
    }

    /// 自分で書いた名前でなければ、元にするものと場所に合わせる。
    fn suggest_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = &mut self.create else { return };
        dialog.message = None;
        dialog.list.scroll_to_item(dialog.chosen.map_or(0, |number| number + 1));
        if dialog.name.read(cx).text() == dialog.suggested {
            let package = dialog.chosen.and_then(|number| dialog.packages.get(number));
            let wanted = package.map_or("新しい文書", |package| &package.manifest.name);
            dialog.suggested = create::free_name(&dialog.place, wanted);
            dialog.name.update(cx, |name, cx| {
                name.set_text(&dialog.suggested, window, cx);
                name.select(window, cx);
            });
        }
        cx.notify();
    }

    fn choose_base(&mut self, chosen: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(dialog) = &mut self.create {
            dialog.chosen = chosen;
        }
        self.suggest_name(window, cx);
    }

    pub fn create_in(&mut self, place: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(dialog) = &mut self.create {
            dialog.place = place;
        }
        self.suggest_name(window, cx);
    }

    fn pick_place(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let answer = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = answer.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let _ = this.update_in(cx, |this, window, cx| this.create_in(path, window, cx));
        })
        .detach();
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
        let name = create::folder_name(dialog.name.read(cx).text())?;
        if !dialog.place.is_dir() {
            return Err("この場所は見つかりません".into());
        }
        // 開いている文書を保存できなければ、作らない。
        self.model.update(cx, |model, cx| {
            if model.project.is_none() || model.save(cx) {
                return Ok(());
            }
            Err(model.notice.clone().unwrap_or_else(|| "開いている文書を保存できません".into()))
        })?;
        let target = dialog.place.join(name);
        let package = dialog.chosen.and_then(|number| dialog.packages.get(number));
        let made = match package {
            Some(package) => package.create_document(&target),
            None => create::blank(&target),
        };
        let root = made.map_err(|error| {
            log::error!("文書を作れない: {error}");
            match error.raw_os_error() {
                Some(_) => "この場所には作れません".to_owned(),
                None => error.to_string(),
            }
        })?;
        let (blank, place) = (package.is_none(), dialog.place.clone());
        self.close_create(cx);
        // すぐに書き始められるように、前に閉じたときの画面は戻さない。
        self.view.clear();
        self.model.update(cx, |model, cx| {
            model.change_settings(cx, |settings| settings.place = Some(place));
            model.open(&root, cx);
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
        let name = input_box(&dialog.name, &theme, cx);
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
                .on_click(
                    cx.listener(move |this, _, window, cx| this.choose_base(chosen, window, cx)),
                )
        });
        let place = dialog.place.display().to_string();
        let card = sheet(
            "create",
            "新しい文書",
            &theme,
            cx.listener(|this, _, _, cx| {
                this.close_create(cx);
            }),
        )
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
        .child(line("名前").child(name))
        .child(
            line("場所").child(div().flex_1().min_w_0().truncate().child(source(place))).child(
                link("create-place", "選ぶ", &theme)
                    .on_click(cx.listener(|this, _, window, cx| this.pick_place(window, cx))),
            ),
        )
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

    pub fn create_name(&self, cx: &gpui::App) -> Option<String> {
        Some(self.create.as_ref()?.name.read(cx).text().to_owned())
    }

    pub fn name_create(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(dialog) = &self.create {
            dialog.name.update(cx, |input, cx| input.set_text(name, window, cx));
        }
    }

    /// 元にするものを名前で選ぶ。`None` は空の文書。
    pub fn base_create(&mut self, name: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = &self.create else { return };
        let chosen = name.map(|name| {
            let found = dialog.packages.iter().position(|package| package.manifest.name == name);
            found.unwrap_or_else(|| panic!("選べない：{name}"))
        });
        self.choose_base(chosen, window, cx);
    }
}
