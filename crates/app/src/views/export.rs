//! 「PDFを出力」の画面。窓の中央に出す。

use std::path::PathBuf;

use gpui::{
    AnimationExt as _, AnyElement, App, ClickEvent, Context, Div, Entity, Focusable, FontWeight,
    MouseButton, Role, Stateful, Subscription, Window, div, prelude::*, px,
};
use te_core::output::{self, Settings};
use te_core::rules::Severity;

use super::{EDGE, Root};
use crate::build::{Export, beside, target};
use crate::input::{Changed, TextInput};
use crate::theme::Theme;
use crate::widgets::{button, glyph, icon, icon_button, input_box, link, motion, source, switch};

/// 警告を一度に出す数。
const SHOWN: usize = 6;

pub struct Dialog {
    folder: PathBuf,
    name: Entity<TextInput>,
    settings: Settings,
    message: Option<String>,
    /// 前に置いたものではないファイルを、上書きすることになる。
    conflict: bool,
    _changes: Subscription,
}

impl Root {
    pub fn show_export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.export.is_some() || self.create.is_some() {
            return;
        }
        self.model.update(cx, |model, _| {
            if model.is_unchecked() {
                model.check();
            }
        });
        let Some(project) = &self.model.read(cx).project else { return };
        let settings = project.settings.output.clone();
        let (folder, name) = target(&settings, &project.folder, project.root());
        let input = cx.new(|cx| TextInput::new("ファイル名", cx));
        input.update(cx, |input, cx| input.set_text(&name, window, cx));
        window.focus(&input.focus_handle(cx), cx);
        let changes = cx.subscribe(&input, |this, _, _: &Changed, cx| this.recheck_export(cx));
        self.menu = None;
        self.export = Some(Dialog {
            folder,
            name: input,
            settings,
            message: None,
            conflict: false,
            _changes: changes,
        });
        self.recheck_export(cx);
    }

    /// 置き場所か名前が変わった。
    fn recheck_export(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = &mut self.export else { return };
        let name = output::file_name(dialog.name.read(cx).text());
        dialog.message = None;
        dialog.conflict =
            name.is_ok_and(|name| output::overwrites(&dialog.settings, &dialog.folder, &name));
        cx.notify();
    }

    pub fn close_export(&mut self, cx: &mut Context<Self>) {
        self.export = None;
        self.refocus = Some(self.editor.focus_handle(cx));
        self.model.update(cx, |model, cx| model.cancel_export(cx));
        cx.notify();
    }

    /// Enter を押した。組んでいる間は、中止にしない。
    pub(super) fn enter_export(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.model.read(cx).export, Export::Running) {
            self.run_export(cx);
        }
    }

    /// いま出している進みぐあい。出していなければ 0。
    #[doc(hidden)]
    pub fn progress(&self, cx: &gpui::App) -> f32 {
        self.progress.read(cx).shown()
    }

    pub fn is_exporting(&self) -> bool {
        self.export.is_some()
    }

    pub fn export_message(&self) -> Option<&str> {
        self.export.as_ref()?.message.as_deref()
    }

    /// 保存先などを変える。
    pub fn change_export(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Settings, &mut PathBuf),
    ) {
        if let Some(dialog) = &mut self.export {
            change(&mut dialog.settings, &mut dialog.folder);
        }
        self.recheck_export(cx);
    }

    pub fn name_export(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(dialog) = &self.export {
            dialog.name.update(cx, |input, cx| input.set_text(name, window, cx));
        }
        self.recheck_export(cx);
    }

    /// 主ボタン。出ている文字のとおりに動く。
    pub fn run_export(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = &mut self.export else { return };
        let overwrite = dialog.conflict;
        dialog.message = None;
        match self.model.read(cx).export {
            Export::Running => self.model.update(cx, |model, cx| model.cancel_export(cx)),
            Export::Ready { .. } => {
                self.model.update(cx, |model, cx| model.place(overwrite, cx));
            }
            Export::Idle => {
                let name = match output::file_name(dialog.name.read(cx).text()) {
                    Ok(name) => name,
                    Err(message) => {
                        dialog.message = Some(message.into());
                        return cx.notify();
                    }
                };
                let model = self.model.read(cx);
                let Some(project) = &model.project else { return };
                // 文書を移しても使えるように、初期値のままなら書かない。
                let mut chosen = dialog.settings.clone();
                let usual = beside(&project.folder, project.root());
                chosen.folder = (dialog.folder != usual).then(|| dialog.folder.clone());
                chosen.name = None;
                if target(&chosen, &project.folder, project.root()).1 != name {
                    chosen.name = Some(name);
                }
                self.model.update(cx, |model, cx| model.export(chosen, overwrite, cx));
            }
        }
        cx.notify();
    }

    /// 出力が終わった。
    pub(super) fn exported(&mut self, result: &Result<PathBuf, String>, cx: &mut Context<Self>) {
        match result {
            Ok(path) => {
                let Some(dialog) = self.export.take() else { return };
                self.refocus = Some(self.editor.focus_handle(cx));
                if dialog.settings.open_pdf {
                    cx.open_with_system(path);
                }
                if dialog.settings.open_folder {
                    cx.reveal_path(path);
                }
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                let text = format!("「{name}」を出力しました");
                self.model.update(cx, |model, cx| model.say(text, cx));
            }
            Err(message) => {
                self.recheck_export(cx);
                if let Some(dialog) = &mut self.export {
                    dialog.message = Some(message.clone());
                }
            }
        }
        cx.notify();
    }

    pub(super) fn render_export(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let dialog = self.export.as_ref()?;
        let theme = self.theme;
        let name = input_box(&dialog.name, &theme, cx);
        let model = self.model.read(cx);
        let running = matches!(model.export, Export::Running);
        let warnings = match &model.export {
            Export::Ready { found, .. } => found.clone(),
            _ => model.export_warnings(),
        };
        let label = match (running, dialog.conflict, warnings.is_empty()) {
            (true, ..) => "中止",
            (_, true, _) => "上書きして出力",
            (_, _, false) => "このまま出力",
            _ => "PDFを出力",
        };
        type Get = fn(&mut Settings) -> &mut bool;
        let switches: [(&'static str, Get); 3] = [
            ("途中のファイルを残さない", |s| &mut s.clean),
            ("終わったらPDFを開く", |s| &mut s.open_pdf),
            ("終わったらフォルダを開く", |s| &mut s.open_folder),
        ];
        let switches = switches.into_iter().enumerate().map(|(number, (label, get))| {
            let on = *get(&mut dialog.settings.clone());
            div().min_h(px(36.)).flex().items_center().child(div().flex_1().child(label)).child(
                switch(("export", number), label, on, &theme).on_click(
                    cx.listener(move |this, _, _, cx| this.change_export(cx, |s, _| *get(s) = !on)),
                ),
            )
        });
        let more = warnings.len().saturating_sub(SHOWN);
        let warnings = (!warnings.is_empty()).then(|| {
            let hover = theme.ink(0.05);
            let rows = warnings.into_iter().take(SHOWN).enumerate().map(|(number, found)| {
                let color =
                    if found.severity == Severity::Error { theme.danger } else { theme.warning };
                let message = found.message.clone();
                div()
                    .id(("warning", number))
                    .role(Role::Button)
                    .aria_label(message.clone())
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(8.))
                    .flex()
                    .gap(px(10.))
                    .cursor_pointer()
                    .hover(move |style| style.bg(hover))
                    .child(icon(glyph::WARNING, 13.).pt(px(2.)).text_color(color))
                    .child(div().flex_1().min_w_0().child(source(message)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.close_export(cx);
                        this.jump(&found, cx);
                    }))
            });
            div().mt(px(10.)).p(px(4.)).rounded(px(12.)).bg(theme.ink(0.03)).children(rows).when(
                more > 0,
                |d| {
                    d.child(
                        div()
                            .px(px(10.))
                            .py(px(6.))
                            .text_color(theme.sub)
                            .child(format!("ほかに {more} 件")),
                    )
                },
            )
        });
        let folder = dialog.folder.display().to_string();
        let close = cx.listener(|this, _: &ClickEvent, _, cx| this.close_export(cx));
        let card = sheet("export", "PDFを出力", &theme, close)
            .child(
                line("保存先")
                    .child(div().flex_1().min_w_0().truncate().child(source(folder)))
                    .child(link("export-folder", "選ぶ", &theme).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.pick(true, cx, |this, path, cx| {
                                this.change_export(cx, |_, folder| *folder = path);
                            });
                        },
                    ))),
            )
            .child(line("ファイル名").child(name).child(div().text_color(theme.sub).child(".pdf")))
            .child(div().h(px(8.)))
            .children(switches)
            .children(warnings)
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
                            .when(dialog.message.is_some(), |d| d.text_color(theme.danger))
                            .when(running, |d| d.child(self.progress.clone()))
                            .children(dialog.message.clone().map(source)),
                    )
                    .child(
                        button("run-export", label, !running, &theme)
                            .min_w(px(112.))
                            .h(px(36.))
                            .on_click(cx.listener(|this, _, _, cx| this.run_export(cx))),
                    ),
            );
        Some(centered("export-in", card))
    }
}

/// 窓の中央に出す画面の、題と閉じるボタンのある面。
pub(super) fn sheet(
    id: &'static str,
    title: &'static str,
    theme: &Theme,
    close: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Dialog)
        .aria_label(title)
        .w(px(460.))
        .max_h_full()
        .overflow_y_scroll()
        .p(px(24.))
        .rounded(px(20.))
        .bg(theme.card)
        .shadow_lg()
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .flex()
        .flex_col()
        .child(
            div()
                .pb(px(12.))
                .flex()
                .items_center()
                .child(
                    div()
                        .flex_1()
                        .text_size(px(17.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title),
                )
                .child(icon_button("close", glyph::CLOSE, "閉じる", false, theme).on_click(close)),
        )
}

/// 見出しのある1行。
pub(super) fn line(label: &'static str) -> Div {
    div()
        .min_h(px(40.))
        .flex()
        .items_center()
        .gap(px(16.))
        .child(div().w(px(84.)).flex_none().child(label))
}

/// 後ろを暗くして、窓の中央に出す。
pub(super) fn centered(id: &'static str, card: Stateful<Div>) -> AnyElement {
    div()
        .absolute()
        .inset_0()
        .p(px(EDGE * 2.))
        .occlude()
        .bg(gpui::black().opacity(0.22))
        .flex()
        .items_center()
        .justify_center()
        .child(
            card.with_animation("card", motion::ease(360), |d, part| d.mt(px(18. * (1. - part)))),
        )
        .with_animation(id, motion::ease(260), |d, part| d.opacity(part))
        .into_any_element()
}
