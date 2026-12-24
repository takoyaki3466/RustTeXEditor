//! テンプレートの一覧、取り込み、確認、承認、文書の作成。

use std::path::PathBuf;
use std::sync::Arc;

use gpui::{AnyElement, Context, Div, FontWeight, div, prelude::*, px};
use te_core::engine::{self, Job, Toolchain};
use te_core::project::Project;
use te_core::rules::{Basis, Profile, Rule, Severity, Status};
use te_core::template::{self, Package, Report};

use super::Root;
use super::popup::{Body, Popup};
use crate::model::now;
use crate::widgets::{self, button, link, row, switch};

/// 開いているテンプレート。
pub struct Detail {
    pub(super) package: Package,
    report: Report,
    /// 継承元も重ねた規則。
    profile: Profile,
    /// 継承元が、承認の後に変わった。
    outdated: bool,
    /// 試しに PDF を作った結果。
    trial: Option<Result<(), String>>,
    trying: bool,
}

impl Detail {
    pub(super) fn name(&self) -> &str {
        &self.package.manifest.name
    }

    pub(super) fn key(&self) -> String {
        self.package.key()
    }
}

impl Root {
    pub(super) fn render_templates(&self, popup: &Popup, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let packages = &self.packages;
        let rows = packages
            .iter()
            .enumerate()
            .map(|(number, package)| {
                let state = if package.has_errors() {
                    "読めない所があります"
                } else if !package.is_approved() {
                    "確認待ち"
                } else if self.outdated.contains(&package.key()) {
                    "継承元が変わりました"
                } else {
                    ""
                };
                let name = if package.manifest.name.is_empty() {
                    "名前なし".to_owned()
                } else if packages
                    .iter()
                    .filter(|p| p.manifest.name == package.manifest.name)
                    .count()
                    > 1
                {
                    super::versions::title(package)
                } else {
                    package.manifest.name.clone()
                };
                row(("package", number), name, state, &theme).on_click(Self::act(
                    popup,
                    cx,
                    move |this, _, cx| {
                        this.open_package(number, cx);
                    },
                ))
            })
            .collect::<Vec<_>>();
        div().flex().flex_col().gap(px(8.)).child(div().flex().flex_col().children(rows)).child(
            div()
                .px(px(12.))
                .pb(px(6.))
                .flex()
                .gap(px(16.))
                .child(link("import-zip", "zip を取り込む", &theme).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.pick(false, cx, |this, path, cx| this.import(path, cx));
                    },
                )))
                .child(link("import-folder", "フォルダを取り込む", &theme).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.pick(true, cx, |this, path, cx| this.import(path, cx));
                    },
                )))
                .when(self.sharable().count() > 1, |d| {
                    d.child(
                        link("common", "共通の決まりを取り出す", &theme)
                            .on_click(cx.listener(|this, _, _, cx| this.show_common(cx))),
                    )
                }),
        )
    }

    pub fn show_templates(&mut self, cx: &mut Context<Self>) {
        self.list_packages(cx);
        self.open_popup(Body::Templates, None, cx);
    }

    pub(super) fn list_packages(&mut self, cx: &gpui::App) {
        let library = &self.model.read(cx).library;
        self.packages = library.list();
        let changed = self.packages.iter().filter(|package| library.is_outdated(package));
        self.outdated = changed.map(Package::key).collect();
    }

    pub fn open_package(&mut self, number: usize, cx: &mut Context<Self>) {
        if let Some(package) = self.packages.get(number).cloned() {
            let detail = self.detail(package, cx);
            self.open_popup(Body::Template(detail), None, cx);
        }
    }

    fn detail(&self, package: Package, cx: &gpui::App) -> Detail {
        let library = &self.model.read(cx).library;
        let report = package.validate(library);
        let (profile, outdated) = (library.profile(&package), library.is_outdated(&package));
        Detail { package, report, profile, outdated, trial: None, trying: false }
    }

    pub fn import(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let library = self.model.read(cx).library.clone();
        let work = cx.background_executor().spawn(async move { library.import(&path, now()) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| this.replace_package(None, result, cx));
        })
        .detach();
    }

    /// 読み直したテンプレートに差し替える。
    pub(super) fn replace_package(
        &mut self,
        id: Option<usize>,
        result: std::io::Result<Package>,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(package) => {
                self.list_packages(cx);
                let detail = self.detail(package, cx);
                let old = self.popups.iter_mut().find(|popup| Some(popup.id) == id);
                match old {
                    Some(popup) => popup.body = Body::Template(detail),
                    None => _ = self.open_popup(Body::Template(detail), None, cx),
                }
            }
            Err(error) => self.model.update(cx, |model, cx| model.say(error.to_string(), cx)),
        }
        cx.notify();
    }

    pub(super) fn render_template(
        &self,
        popup: &Popup,
        detail: &Detail,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme;
        let package = &detail.package;
        let manifest = &package.manifest;
        let approved = package.is_approved();
        let using = self.model.read(cx).package.as_ref().is_some_and(|p| p.key() == package.key());
        let ready = self.model.read(cx).project.is_some();
        let mut body: Vec<AnyElement> = Vec::new();
        for text in [&manifest.description, &manifest.usage] {
            if !text.is_empty() {
                body.push(div().px(px(12.)).child(text.clone()).into_any_element());
            }
        }
        let heading = |text: &'static str| {
            div()
                .px(px(12.))
                .pt(px(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(text)
                .into_any_element()
        };
        let issues: Vec<_> = detail
            .report
            .issues
            .iter()
            .map(|issue| (issue.severity, format!("{}：{}", issue.place, issue.message)))
            .chain(detail.report.cases.iter().filter_map(|case| {
                Some((Severity::Error, format!("{}：{}", case.id, case.failure.clone()?)))
            }))
            .collect();
        if !issues.is_empty() {
            body.push(heading("直すところ"));
            for (severity, text) in issues {
                let color = if severity == Severity::Error { theme.danger } else { theme.warning };
                body.push(div().px(px(12.)).text_color(color).child(text).into_any_element());
            }
        }
        if detail.outdated {
            body.push(heading("継承元が変わりました"));
            let text = "試験をやり直した結果を確かめて、承認し直してください";
            body.push(div().px(px(12.)).child(text).into_any_element());
        }
        // 継承元のもの、自分のもの、食い違うために使わないものの順に並べる。
        let refused = |rule: &&Rule| {
            detail.profile.conflicts.iter().any(|issue| issue.place == rule.id)
                && !detail.profile.rules.contains(rule)
        };
        let rules: Vec<&Rule> =
            detail.profile.rules.iter().chain(package.rules.iter().filter(refused)).collect();
        if rules.is_empty() {
            body.push(div().px(px(12.)).child("決まりはまだありません").into_any_element());
        } else {
            body.push(heading("決まり"));
            for (number, rule) in rules.into_iter().enumerate() {
                let own = rule.package == package.key();
                let on = rule.is_active();
                let (id, name) = (
                    rule.id.clone(),
                    if rule.description.is_empty() {
                        rule.id.clone()
                    } else {
                        rule.description.clone()
                    },
                );
                let source = match (rule.basis, rule.source.is_empty()) {
                    (Basis::Confirmed, _) => rule.source.clone(),
                    (_, true) => "推定".to_owned(),
                    (_, false) => format!("推定（{}）", rule.source),
                };
                let over = detail.profile.replaced.iter().find(|(lower, _)| lower.id == rule.id);
                let origin = if refused(&rule) {
                    Some((
                        "継承元の必須の決まりと食い違うため、使いません".to_owned(),
                        theme.danger,
                    ))
                } else if let Some((_, upper)) = over.filter(|_| own) {
                    let name = self.package_title(&upper.package);
                    Some((format!("「{name}」の決まりを上書き"), theme.accent))
                } else {
                    let name = (!own).then(|| self.package_title(&rule.package));
                    name.map(|name| (format!("「{name}」から継承"), theme.accent))
                };
                body.push(
                    div()
                        .px(px(12.))
                        .py(px(5.))
                        .flex()
                        .items_center()
                        .gap(px(16.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(widgets::source(name))
                                .child(div().text_color(theme.sub).text_size(px(12.)).child(source))
                                .children(origin.map(|(text, color)| {
                                    div().text_color(color).text_size(px(12.)).child(text)
                                })),
                        )
                        // 承認した後は変えない。変えると承認が外れるため。
                        .when(!approved && own, |d| {
                            d.child(
                                switch(("rule", number), "この決まりを使う", on, &theme).on_click(
                                    Self::act(popup, cx, move |this, _, cx| {
                                        let status =
                                            if on { Status::Unverified } else { Status::Verified };
                                        this.set_rule(&id, status, cx);
                                    }),
                                ),
                            )
                        })
                        .into_any_element(),
                );
            }
        }
        if let Some(result) = &detail.trial {
            body.push(match result {
                Ok(()) => {
                    div().px(px(12.)).pt(px(12.)).child("PDF を作れました").into_any_element()
                }
                Err(message) => div()
                    .px(px(12.))
                    .pt(px(12.))
                    .text_color(theme.danger)
                    .child(message.clone())
                    .into_any_element(),
            });
        }
        let mut links: Vec<AnyElement> = Vec::new();
        if !approved && package.has_original() {
            let label = if detail.trying { "作成中" } else { "試しに PDF を作る" };
            links.push(
                link("trial", label, &theme)
                    .on_click(Self::act(popup, cx, |this, _, cx| this.try_package(cx)))
                    .into_any_element(),
            );
        }
        if !approved {
            links.push(
                link("ask", "AI に渡す資料を書き出す", &theme)
                    .on_click(Self::act(popup, cx, |this, _, cx| this.export_request(cx)))
                    .into_any_element(),
            );
            links.push(
                link("answer", "AI の答えを取り込む", &theme)
                    .on_click(Self::act(popup, cx, |this, _, cx| {
                        this.pick(true, cx, |this, path, cx| this.import_answer(path, cx));
                    }))
                    .into_any_element(),
            );
        }
        let ruled = package.provenance.original.is_empty();
        if !ruled && self.others(package).next().is_some() {
            links.push(
                link("versions", "ほかの版と比べる", &theme)
                    .on_click(Self::act(popup, cx, |this, _, cx| this.show_versions(cx)))
                    .into_any_element(),
            );
        }
        if approved && package.provenance.method == "common" {
            links.push(
                link("inherit", "元のテンプレートの新しい版に継承させる", &theme)
                    .on_click(Self::act(popup, cx, |this, _, cx| this.inherit_common(cx)))
                    .into_any_element(),
            );
        }
        if approved && !ruled && !package.has_original() {
            links.push(div().child("文書を作るには、大学の配布物が要ります").into_any_element());
        }
        if approved && ready && !using && !ruled {
            links.push(
                link("use", "この文書に使う", &theme)
                    .on_click(Self::act(popup, cx, |this, _, cx| {
                        let Some(detail) = this.detail_open() else { return };
                        let key = detail.package.key();
                        this.model.update(cx, |model, cx| model.use_template(Some(key), cx));
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }
        if using {
            links.push(
                link("unuse", "この文書に使うのをやめる", &theme)
                    .on_click(Self::act(popup, cx, |this, _, cx| {
                        this.model.update(cx, |model, cx| model.use_template(None, cx));
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }
        let main = if !approved || detail.outdated {
            detail.report.passed().then(|| {
                self.done_button("承認する")
                    .on_click(Self::act(popup, cx, |this, _, cx| this.approve(cx)))
            })
        } else if ruled {
            None
        } else if package.has_original() {
            Some(
                self.done_button("文書を作る")
                    .on_click(Self::act(popup, cx, |this, _, cx| this.create_document(cx))),
            )
        } else {
            Some(button("fill", "配布物の zip を選ぶ", false, &theme).on_click(Self::act(
                popup,
                cx,
                |this, _, cx| {
                    this.pick(false, cx, |this, path, cx| this.fill(path, cx));
                },
            )))
        };
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(div().flex().flex_col().gap(px(4.)).children(body))
            .child(
                div()
                    .pl(px(12.))
                    .flex()
                    .items_center()
                    .gap(px(16.))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_wrap()
                            .gap_x(px(16.))
                            .gap_y(px(4.))
                            .children(links),
                    )
                    .children(main),
            )
    }

    pub(super) fn detail_open(&self) -> Option<&Detail> {
        match &self.active()?.body {
            Body::Template(detail) => Some(detail),
            _ => None,
        }
    }

    fn detail_mut(&mut self) -> Option<&mut Detail> {
        match &mut self.active_mut()?.body {
            Body::Template(detail) => Some(detail),
            _ => None,
        }
    }

    pub(super) fn active_id(&self) -> Option<usize> {
        self.active().map(|popup| popup.id)
    }

    fn set_rule(&mut self, id: &str, status: Status, cx: &mut Context<Self>) {
        let Some(detail) = self.detail_open() else { return };
        let result = template::set_status(&detail.package, id, status);
        self.replace_package(self.active_id(), result, cx);
    }

    pub fn approve(&mut self, cx: &mut Context<Self>) {
        let library = self.model.read(cx).library.clone();
        let Some(detail) = self.detail_mut() else { return };
        let mut package = detail.package.clone();
        let result = library
            .register(&mut package, &detail.report, now())
            .and_then(|()| Package::load(&package.folder));
        self.replace_package(self.active_id(), result, cx);
    }

    pub fn fill(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let library = self.model.read(cx).library.clone();
        let Some(detail) = self.detail_open() else { return };
        let (id, package) = (self.active_id(), detail.package.clone());
        let work =
            cx.background_executor().spawn(async move { library.fill_original(&package, &path) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| this.replace_package(id, result, cx));
        })
        .detach();
    }

    /// 保存先の名前を決めてもらう。
    pub(super) fn ask_folder(
        &mut self,
        name: &str,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, PathBuf, &mut Context<Self>) + 'static,
    ) {
        let start = std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .unwrap_or_default()
            .join("Documents");
        let answer = cx.prompt_for_new_path(&start, Some(name));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = answer.await else { return };
            let _ = this.update(cx, |this, cx| then(this, path, cx));
        })
        .detach();
    }

    fn create_document(&mut self, cx: &mut Context<Self>) {
        let Some(detail) = self.detail_open() else { return };
        let name = detail.package.manifest.name.clone();
        self.ask_folder(&name, cx, |this, path, cx| this.create_at(path, cx));
    }

    pub fn create_at(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let Some(detail) = self.detail_open() else { return };
        match detail.package.create_document(&path) {
            Ok(root) => self.open_path(root, cx),
            Err(error) => self.model.update(cx, |model, cx| model.say(error.to_string(), cx)),
        }
    }

    fn export_request(&mut self, cx: &mut Context<Self>) {
        let Some(detail) = self.detail_open() else { return };
        let package = detail.package.clone();
        let name = format!("{} AI への依頼", package.manifest.name);
        self.ask_folder(&name, cx, move |this, path, cx| {
            let result = this.model.read(cx).library.export_request(&package, &path);
            let message = match result {
                Ok(_) => {
                    "資料を書き出しました。AI の答えは、同じフォルダの answer に入れてください"
                        .to_owned()
                }
                Err(error) => error.to_string(),
            };
            this.model.update(cx, |model, cx| model.say(message, cx));
        });
    }

    pub fn import_answer(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let Some(detail) = self.detail_open() else { return };
        let result = self.model.read(cx).library.import_answer(&detail.package, &path, now());
        self.replace_package(self.active_id(), result, cx);
    }

    /// 一時フォルダに文書を作り、PDF になるか確かめる。外部プログラムは動かさない。
    pub fn try_package(&mut self, cx: &mut Context<Self>) {
        let tex = self.model.read(cx).settings.tex.clone();
        let Some(detail) = self.detail_mut() else { return };
        if detail.trying {
            return;
        }
        detail.trying = true;
        detail.trial = None;
        let package = detail.package.clone();
        let key = package.key();
        let work = cx.background_executor().spawn(async move {
            let folder = std::env::temp_dir().join(format!(
                "texeditor-trial-{}-{}",
                std::process::id(),
                now()
            ));
            let result = trial(&package, &folder, tex.as_deref());
            let _ = std::fs::remove_dir_all(&folder);
            result
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                let details = this.popups.iter_mut().filter_map(|popup| match &mut popup.body {
                    Body::Template(detail) => Some(detail),
                    _ => None,
                });
                if let Some(detail) = { details }.find(|detail| detail.key() == key) {
                    detail.trying = false;
                    detail.trial = Some(result);
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    #[doc(hidden)]
    pub fn package_name(&self) -> Option<&str> {
        let detail = self.detail_open()?;
        Some(&detail.package.manifest.name)
    }

    #[doc(hidden)]
    pub fn package_keys(&self) -> Vec<String> {
        self.packages.iter().map(Package::key).collect()
    }

    /// すべての決まりを、確かめたことにする。通し確認で使う。
    #[doc(hidden)]
    pub fn trust_rules(&mut self, cx: &mut Context<Self>) {
        let Some(detail) = self.detail_open() else { return };
        let ids: Vec<String> = detail.package.rules.iter().map(|rule| rule.id.clone()).collect();
        for id in ids {
            self.set_rule(&id, Status::Verified, cx);
        }
    }

    #[doc(hidden)]
    pub fn has_packages(&self) -> bool {
        !self.packages.is_empty()
    }

    #[doc(hidden)]
    pub fn trial_result(&self) -> Option<bool> {
        let detail = self.detail_open()?;
        detail.trial.as_ref().map(Result::is_ok)
    }
}

fn trial(
    package: &Package,
    folder: &std::path::Path,
    tex: Option<&std::path::Path>,
) -> Result<(), String> {
    let root = package.create_document(folder).map_err(|error| error.to_string())?;
    let project = Project::open(&root).map_err(|error| error.to_string())?;
    let recipe = package.recipe(None).ok_or("使う TeX がわかりません")?;
    let root = project.root().ok_or("最初に読むファイルがわかりません")?.to_owned();
    let job = Job {
        folder: project.folder.clone(),
        root,
        recipe,
        tools: Toolchain::detect(tex),
        quick: false,
    };
    let outcome = engine::run(&job, &Arc::default()).map_err(|error| error.to_string())?;
    if outcome.success() {
        return Ok(());
    }
    let messages = te_core::texlog::parse(&outcome.log);
    let first = messages.iter().find(|message| message.severity == Severity::Error);
    Err(first.map_or("PDF を作れませんでした".to_owned(), |message| message.text.clone()))
}
