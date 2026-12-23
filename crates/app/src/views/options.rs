//! 設定。上がアプリ、下が開いている文書のもの。

use std::path::PathBuf;

use gpui::{
    AnyElement, Context, Div, FontWeight, PathPromptOptions, SharedString, div, prelude::*, px,
};
use te_core::engine::ENGINES;

use super::Root;
use crate::settings::ThemeMode;
use crate::widgets::{button, link, row, segment, segments, slider, switch};

impl Root {
    fn option(&self, label: &'static str, control: impl IntoElement) -> Div {
        div()
            .px(px(12.))
            .min_h(px(40.))
            .flex()
            .items_center()
            .gap(px(16.))
            .child(div().flex_1().min_w_0().child(label))
            .child(control)
    }

    fn title(text: impl Into<SharedString>) -> Div {
        div()
            .px(px(12.))
            .pt(px(16.))
            .pb(px(4.))
            .font_weight(FontWeight::SEMIBOLD)
            .child(text.into())
    }

    pub(super) fn render_options(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let settings = self.model.read(cx).settings.clone();
        let mut rows: Vec<AnyElement> = Vec::new();
        let modes = [
            (ThemeMode::System, "Windows に合わせる"),
            (ThemeMode::Light, "ライト"),
            (ThemeMode::Dark, "ダーク"),
        ];
        let choices = modes.into_iter().enumerate().map(|(number, (mode, name))| {
            segment(("theme", number), name, settings.theme == mode, &theme).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.model.update(cx, |model, cx| model.change_settings(cx, |s| s.theme = mode))
                },
            ))
        });
        rows.push(self.option("明るさ", segments(&theme).children(choices)).into_any_element());
        let (moving, done) = (cx.entity(), cx.entity());
        rows.push(
            self.option(
                "ガラスの透け方",
                slider(
                    "ガラスの透け方",
                    settings.glass,
                    self.sliding,
                    &theme,
                    move |value, _, cx| {
                        moving.update(cx, |this, cx| {
                            this.sliding = true;
                            this.model.update(cx, |model, cx| {
                                model.settings.glass = value;
                                cx.notify();
                            });
                            cx.notify();
                        });
                    },
                    move |_, cx| {
                        done.update(cx, |this, cx| {
                            this.sliding = false;
                            this.model.update(cx, |model, cx| model.change_settings(cx, |_| {}));
                            cx.notify();
                        });
                    },
                ),
            )
            .into_any_element(),
        );
        let sizes = [12., 14., 17., 20.].into_iter().zip(["小", "標準", "大", "特大"]).enumerate();
        let sizes = sizes.map(|(number, (size, name))| {
            segment(("size", number), name, (settings.font_size - size).abs() < 0.9, &theme)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.model
                        .update(cx, |model, cx| model.change_settings(cx, |s| s.font_size = size));
                }))
        });
        rows.push(self.option("ソースの文字", segments(&theme).children(sizes)).into_any_element());
        type Get = fn(&mut crate::settings::Settings) -> &mut bool;
        let switches: [(&'static str, Get); 3] = [
            ("保存したら PDF を作る", |s| &mut s.build_on_save),
            ("作れなかったとき、前の PDF を残す", |s| &mut s.keep_pdf),
            ("入力した句読点を、文書の形に直す", |s| &mut s.convert_typed),
        ];
        for (number, (label, get)) in switches.into_iter().enumerate() {
            let on = *get(&mut settings.clone());
            let control = switch(("option", number), label, on, &theme).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.model.update(cx, |model, cx| model.change_settings(cx, |s| *get(s) = !on));
                },
            ));
            rows.push(self.option(label, control).into_any_element());
        }
        let folder =
            settings.tex.as_ref().map_or("自動で探す".to_owned(), |p| p.display().to_string());
        rows.push(
            self.option(
                "TeX のフォルダ",
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .min_w_0()
                    .child(div().min_w_0().truncate().text_color(theme.sub).child(folder))
                    .when(settings.tex.is_some(), |d| {
                        d.child(link("tex-auto", "自動に戻す", &theme).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.model.update(cx, |model, cx| {
                                    model.change_settings(cx, |s| s.tex = None)
                                });
                            },
                        )))
                    })
                    .child(
                        link("tex", "選ぶ", &theme)
                            .on_click(cx.listener(|this, _, _, cx| this.choose_tex(cx))),
                    ),
            )
            .into_any_element(),
        );
        rows.extend(self.document_options(cx));
        self.panel("設定", cx).child(
            div()
                .id("options")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .children(rows),
        )
    }

    fn document_options(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = self.theme;
        let model = self.model.read(cx);
        let Some(project) = &model.project else { return Vec::new() };
        let mut rows = vec![Self::title("この文書").into_any_element()];
        let engine = model.engine();
        let allowed: Vec<String> = match &model.package {
            Some(package) if !package.manifest.engines.is_empty() => {
                package.manifest.engines.clone()
            }
            _ => ENGINES.iter().map(|name| (*name).to_owned()).collect(),
        };
        let choices = allowed.into_iter().enumerate().map(|(number, name)| {
            let on = engine.as_ref() == Some(&name);
            segment(("engine", number), name.clone(), on, &theme).on_click(cx.listener(
                move |this, _, _, cx| {
                    let name = name.clone();
                    this.model.update(cx, |model, cx| {
                        model.change_project(cx, |s| s.engine = Some(name))
                    });
                },
            ))
        });
        rows.push(
            div()
                .px(px(12.))
                .py(px(4.))
                .child("使う TeX")
                .child(div().pt(px(6.)).flex().child(segments(&theme).children(choices)))
                .into_any_element(),
        );
        if model.needs_programs() {
            let on = model.allows_programs();
            let key = model.permission_key();
            let control = switch("programs", "外部プログラムの実行を許す", on, &theme).on_click(
                cx.listener(move |this, _, _, cx| {
                    let next = (!on).then(|| key.clone());
                    this.model.update(cx, |model, cx| {
                        model.change_project(cx, |s| s.shell_escape_for = next)
                    });
                }),
            );
            rows.push(self.option("外部プログラムの実行を許す", control).into_any_element());
            let reason = model
                .package
                .as_ref()
                .map(|p| p.manifest.shell_escape.clone())
                .filter(|t| !t.is_empty());
            let reason =
                reason.unwrap_or("minted がコードの色分けに外部プログラムを使います".into());
            rows.push(
                div()
                    .px(px(12.))
                    .text_color(theme.sub)
                    .text_size(px(12.))
                    .child(reason)
                    .into_any_element(),
            );
        }
        let candidates = project.root_candidates();
        if candidates.len() > 1 || project.root().is_none() {
            rows.push(Self::title("最初に読むファイル").into_any_element());
            for (number, name) in candidates.into_iter().enumerate() {
                let on = project.root() == Some(&name);
                let target = name.clone();
                rows.push(
                    self.option_row(("root", number), name, on)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let name = target.clone();
                            this.model.update(cx, |model, cx| {
                                model.change_project(cx, |s| s.root = Some(name))
                            });
                        }))
                        .into_any_element(),
                );
            }
        }
        let history = project.history().entry;
        if !history.is_empty() {
            rows.push(Self::title("変更の記録").into_any_element());
            let more = history.len() > self.limit;
            for (number, entry) in history.into_iter().rev().take(self.limit).enumerate() {
                let files =
                    entry.file.iter().map(|file| file.path.clone()).collect::<Vec<_>>().join("、");
                rows.push(
                    row(
                        ("history", number),
                        format!("「{}」の前に戻す", entry.label),
                        files,
                        &theme,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.restore(&entry, cx);
                    }))
                    .into_any_element(),
                );
            }
            if more {
                rows.push(self.more(cx).into_any_element());
            }
        }
        rows
    }

    /// 選択肢を縦に並べた行。
    pub(super) fn option_row(
        &self,
        id: impl Into<gpui::ElementId>,
        label: String,
        on: bool,
    ) -> gpui::Stateful<Div> {
        let hover = self.theme.ink(0.05);
        div()
            .id(id)
            .role(gpui::Role::RadioButton)
            .aria_label(label.clone())
            .aria_selected(on)
            .flex_none()
            .px(px(12.))
            .h(px(34.))
            .rounded(px(10.))
            .flex()
            .items_center()
            .cursor_pointer()
            .when(on, |d| d.bg(self.theme.ink(0.08)))
            .when(!on, |d| d.hover(move |style| style.bg(hover)))
            .child(label)
    }

    fn restore(&mut self, entry: &te_core::project::HistoryEntry, cx: &mut Context<Self>) {
        let edits =
            self.model.read(cx).project.as_ref().map(|project| project.restore_edits(entry));
        match edits {
            Some(Ok(edits)) if !edits.is_empty() => {
                let title = format!("「{}」の前に戻す", entry.label);
                self.propose(super::changes::Proposal::new(title, edits), false, cx);
            }
            Some(Err(error)) => {
                log::error!("戻せない: {error}");
                self.model.update(cx, |model, cx| model.say("記録を読めないため、戻せません", cx));
            }
            _ => self.model.update(cx, |model, cx| model.say("いまの内容と同じです", cx)),
        }
    }

    fn choose_tex(&mut self, cx: &mut Context<Self>) {
        self.pick(true, cx, |this, path, cx| {
            this.model.update(cx, |model, cx| model.change_settings(cx, |s| s.tex = Some(path)));
        });
    }

    /// ファイルかフォルダを選んでもらい、選んだら `then` を呼ぶ。
    pub(super) fn pick(
        &mut self,
        folder: bool,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, PathBuf, &mut Context<Self>) + 'static,
    ) {
        let answer = cx.prompt_for_paths(PathPromptOptions {
            files: !folder,
            directories: folder,
            multiple: false,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = answer.await else { return };
            let Some(path) = paths.first().cloned() else { return };
            let _ = this.update(cx, |this, cx| then(this, path, cx));
        })
        .detach();
    }

    /// 決められなかった文字コードを選ぶ。
    pub(super) fn render_encodings(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let model = self.model.read(cx);
        let undecided = model.project.as_ref().map(|p| (p.folder.clone(), p.undecided.clone()));
        let Some((folder, undecided)) = undecided else { return div() };
        let mut rows = Vec::new();
        for (file, candidates) in undecided {
            rows.push(Self::title(file.clone()).into_any_element());
            let bytes = std::fs::read(folder.join(&file)).unwrap_or_default();
            for encoding in candidates {
                // 読める日本語になっているかを、見比べてもらう。
                let sample = encoding.decode(&bytes).unwrap_or_default();
                let sample =
                    sample.lines().find(|line| !line.is_ascii()).unwrap_or("").trim().to_owned();
                let file = file.clone();
                let id = SharedString::from(format!("{file}-{}", encoding.name()));
                rows.push(
                    row(id, sample, encoding.name(), &theme)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.model
                                .update(cx, |model, cx| model.decide_encoding(&file, encoding, cx));
                            let left = this
                                .model
                                .read(cx)
                                .project
                                .as_ref()
                                .is_some_and(|p| !p.undecided.is_empty());
                            if !left {
                                this.show_pdf(cx);
                            }
                            cx.notify();
                        }))
                        .into_any_element(),
                );
            }
        }
        self.panel("読める文を選んでください", cx).child(
            div()
                .id("encodings")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .children(rows),
        )
    }

    pub(super) fn done_button(&self, label: &'static str) -> gpui::Stateful<Div> {
        button("done", label, true, &self.theme)
    }
}
