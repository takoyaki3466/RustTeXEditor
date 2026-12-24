//! テンプレートの版の違い、決まりの引き継ぎ、共通の決まりの取り出し。

use std::collections::BTreeSet;

use gpui::{AnyElement, Context, Div, FontWeight, div, prelude::*, px};
use te_core::template::Package;
use te_core::versions::{self, Difference, Kind};

use super::Root;
use super::popup::{Body, Popup};
use crate::model::now;
use crate::widgets::{self, link, row, switch};

/// 一度に出す、違いの数。
const SHOWN: usize = 40;

/// 比べている2つの版。`new` は、テンプレートの画面で開いていたもの。
pub(super) struct Versions {
    new: Package,
    /// 選べる旧版。同じ名前のものが先。
    others: Vec<Package>,
    at: Option<usize>,
    difference: Option<Difference>,
}

pub(super) fn title(package: &Package) -> String {
    format!("{} 版 {}", package.manifest.name, package.manifest.version)
}

impl Versions {
    pub(super) fn title(&self) -> String {
        format!("{} の違い", title(&self.new))
    }

    /// 同じ版についての画面か。
    pub(super) fn is_same(&self, other: &Self) -> bool {
        (self.new.key(), self.new.is_draft()) == (other.new.key(), other.new.is_draft())
    }

    fn old(&self) -> Option<&Package> {
        self.others.get(self.at?)
    }
}

impl Root {
    /// `id@版` の、画面に出す名前。
    pub(super) fn package_title(&self, key: &str) -> String {
        self.packages.iter().find(|p| p.key() == key).map_or_else(|| key.to_owned(), title)
    }

    /// 比べられる、ほかの版。
    pub(super) fn others<'a>(&'a self, package: &Package) -> impl Iterator<Item = &'a Package> {
        let (key, draft) = (package.key(), package.is_draft());
        self.packages.iter().filter(move |other| {
            (other.key(), other.is_draft()) != (key.clone(), draft)
                && other.is_approved()
                && !other.provenance.original.is_empty()
        })
    }

    /// 共通の決まりを取り出せるもの。
    pub(super) fn sharable(&self) -> impl Iterator<Item = &Package> {
        self.packages.iter().filter(|package| {
            package.is_approved()
                && package.manifest.extends.is_none()
                && !package.provenance.original.is_empty()
        })
    }

    pub fn show_versions(&mut self, cx: &mut Context<Self>) {
        let Some(new) = self.detail_open().map(|detail| detail.package.clone()) else { return };
        let mut others: Vec<Package> = self.others(&new).cloned().collect();
        others.sort_by_key(|other| other.manifest.id != new.manifest.id);
        self.open_popup(
            Body::Versions(Versions { new, others, at: None, difference: None }),
            None,
            cx,
        );
    }

    fn versions_mut(&mut self) -> Option<&mut Versions> {
        match &mut self.active_mut()?.body {
            Body::Versions(versions) => Some(versions),
            _ => None,
        }
    }

    /// 比べる旧版を選ぶ。`None` なら選び直す。
    pub fn compare_with(&mut self, at: Option<usize>, cx: &mut Context<Self>) {
        let library = self.model.read(cx).library.clone();
        let Some(versions) = self.versions_mut() else { return };
        versions.at = at;
        versions.difference = None;
        cx.notify();
        let Some(old) = versions.old().cloned() else { return };
        let new = versions.new.clone();
        let key = (old.key(), new.key());
        let work = cx.background_spawn(async move { versions::compare(&library, &old, &new) });
        cx.spawn(async move |this, cx| {
            let difference = work.await;
            let _ = this.update(cx, |this, cx| {
                let found = this.popups.iter_mut().find_map(|popup| match &mut popup.body {
                    Body::Versions(versions)
                        if versions
                            .old()
                            .is_some_and(|old| (old.key(), versions.new.key()) == key) =>
                    {
                        Some(versions)
                    }
                    _ => None,
                });
                if let Some(versions) = found {
                    versions.difference = Some(difference);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// 引き継げる候補を、確認待ちの新版へ写す。
    pub fn carry_rules(&mut self, cx: &mut Context<Self>) {
        let Some(versions) = self.versions_mut() else { return };
        let (Some(old), Some(difference)) = (versions.old(), &versions.difference) else { return };
        let result = versions::carry(old, &versions.new, &difference.carry, now());
        if let Ok(package) = &result {
            // 開いたままの違いの画面と、テンプレートの画面の両方を新しくする。
            let (at, package) = (versions.at, package.clone());
            versions.new = package;
            self.compare_with(at, cx);
        }
        // 引き継いだ決まりを確かめるので、テンプレートの画面を一番上に出し直す。
        if let Ok(package) = &result {
            let key = package.key();
            self.popups.retain(|popup| match &popup.body {
                Body::Template(detail) => detail.key() != key || !detail.package.is_draft(),
                _ => true,
            });
        }
        self.replace_package(None, result, cx);
    }

    fn export_difference(&mut self, cx: &mut Context<Self>) {
        let Some(versions) = self.versions_mut() else { return };
        let Some(old) = versions.old().cloned() else { return };
        let new = versions.new.clone();
        let name = format!("{} AI への依頼", new.manifest.name);
        self.ask_folder(&name, cx, move |this, path, cx| {
            let result = this.model.read(cx).library.export_difference(&old, &new, &path);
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

    #[doc(hidden)]
    pub fn version_names(&mut self) -> Vec<String> {
        let others = self.versions_mut().map(|versions| &versions.others);
        others.into_iter().flatten().map(|other| other.manifest.name.clone()).collect()
    }

    #[doc(hidden)]
    pub fn versions_of(&mut self) -> Option<&str> {
        Some(self.versions_mut()?.new.manifest.name.as_str())
    }

    /// 比べた結果。通し確認で使う。
    #[doc(hidden)]
    pub fn difference(&mut self) -> Option<&Difference> {
        self.versions_mut()?.difference.as_ref()
    }

    pub(super) fn render_versions(
        &self,
        popup: &Popup,
        versions: &Versions,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme;
        let body = div().flex().flex_col().gap(px(8.));
        let Some(old) = versions.old() else {
            let rows = versions.others.iter().enumerate().map(|(number, other)| {
                row(("old", number), title(other), "", &theme).on_click(Self::act(
                    popup,
                    cx,
                    move |this, _, cx| this.compare_with(Some(number), cx),
                ))
            });
            let rows: Vec<_> = rows.collect();
            let lead = div().px(px(12.)).text_color(theme.sub).child("前の版を選んでください");
            return body.child(lead).children(rows);
        };
        let body = body.child(
            div()
                .px(px(12.))
                .flex()
                .items_center()
                .gap(px(16.))
                .child(div().flex_1().min_w_0().child(format!("前の版は {}", title(old))))
                .child(link("again", "選び直す", &theme).on_click(Self::act(
                    popup,
                    cx,
                    |this, _, cx| this.compare_with(None, cx),
                ))),
        );
        let Some(difference) = &versions.difference else {
            return body.child(div().px(px(12.)).text_color(theme.sub).child("比べています"));
        };

        let heading = |text: String| {
            div().px(px(12.)).pt(px(8.)).font_weight(FontWeight::SEMIBOLD).child(text)
        };
        let line = |tag: &'static str, color, text: String, detail: String| {
            div()
                .px(px(12.))
                .flex()
                .gap(px(12.))
                .when(!tag.is_empty(), |d| {
                    d.child(div().flex_none().w(px(32.)).text_color(color).child(tag))
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(widgets::source(text))
                        .when(!detail.is_empty(), |d| {
                            d.child(div().text_color(theme.sub).text_size(px(12.)).child(detail))
                        }),
                )
                .into_any_element()
        };
        // 決まりは、ID ではなく説明で出す。
        let name = |id: &str| {
            let rules = versions.new.rules.iter().chain(&old.rules);
            let rule = { rules }.find(|rule| rule.id == id && !rule.description.is_empty());
            rule.map_or_else(|| id.to_owned(), |rule| rule.description.clone())
        };
        let mut parts: Vec<AnyElement> = Vec::new();
        if difference.partial {
            let text = "原本がないため、ファイルの中身は比べられません";
            parts.push(div().px(px(12.)).text_color(theme.warning).child(text).into_any_element());
        }
        if difference.groups.is_empty() {
            parts.push(div().px(px(12.)).child("違いはありません").into_any_element());
        }
        if !difference.carry.is_empty() {
            parts.push(heading("引き継げる候補".into()).into_any_element());
            let carry = difference.carry.iter();
            parts.extend(carry.map(|id| line("", theme.sub, name(id), String::new())));
        }
        if !difference.recheck.is_empty() {
            parts.push(heading("確かめ直すもの".into()).into_any_element());
            let recheck = difference.recheck.iter();
            parts.extend(recheck.map(|(id, reason)| line("", theme.sub, name(id), reason.clone())));
        }
        let changed: Vec<_> =
            difference.trials.iter().filter(|trial| trial.old != trial.new).collect();
        if !difference.trials.is_empty() {
            parts.push(heading("前の版の試験".into()).into_any_element());
            let text = match changed.len() {
                0 => format!("{} 件とも、結果は変わりません", difference.trials.len()),
                count => {
                    format!("{} 件のうち {count} 件の結果が変わります", difference.trials.len())
                }
            };
            parts.push(div().px(px(12.)).child(text).into_any_element());
            for trial in changed.into_iter().take(SHOWN) {
                let detail = trial.new.clone().unwrap_or_else(|| "通るようになります".into());
                parts.push(line("", theme.sub, trial.id.clone(), detail));
            }
        }
        for (group, changes) in &difference.groups {
            parts.push(heading((*group).to_owned()).into_any_element());
            for (kind, what) in changes.iter().take(SHOWN) {
                let color = match kind {
                    Kind::Added => theme.accent,
                    Kind::Removed => theme.danger,
                    Kind::Changed => theme.warning,
                };
                let what = if *group == "決まり" { name(what) } else { what.clone() };
                parts.push(line(kind.name(), color, what, String::new()));
            }
            if let Some(rest) = changes.len().checked_sub(SHOWN + 1) {
                let text = format!("ほか {} 件", rest + 1);
                parts.push(line("", theme.sub, text, String::new()));
            }
        }
        let draft = versions.new.is_draft();
        let carry = draft && !difference.carry.is_empty();
        body.children(parts).when(draft, |d| {
            d.child(
                div()
                    .pl(px(12.))
                    .pt(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(16.))
                    .child(div().flex_1().child(
                        link("ask", "違いを添えて AI 用に書き出す", &theme).on_click(Self::act(
                            popup,
                            cx,
                            |this, _, cx| this.export_difference(cx),
                        )),
                    ))
                    .when(carry, |d| {
                        d.child(self.done_button("候補を引き継ぐ").on_click(Self::act(
                            popup,
                            cx,
                            |this, _, cx| this.carry_rules(cx),
                        )))
                    }),
            )
        })
    }

    // ---- 共通の決まり ----

    pub fn show_common(&mut self, cx: &mut Context<Self>) {
        self.open_popup(Body::Common(BTreeSet::new()), None, cx);
    }

    pub fn choose_common(&mut self, key: &str, cx: &mut Context<Self>) {
        if let Some(Body::Common(chosen)) = self.active_mut().map(|popup| &mut popup.body)
            && !chosen.remove(key)
        {
            chosen.insert(key.to_owned());
        }
        cx.notify();
    }

    pub fn make_common(&mut self, cx: &mut Context<Self>) {
        let Some(Body::Common(chosen)) = self.active().map(|popup| &popup.body) else { return };
        let packages: Vec<Package> =
            self.sharable().filter(|package| chosen.contains(&package.key())).cloned().collect();
        let result = self.model.read(cx).library.common(&packages, now());
        if result.is_ok() {
            self.popups.retain(|popup| !matches!(popup.body, Body::Common(_)));
        }
        self.replace_package(None, result, cx);
    }

    /// 共通の決まりを取り出した元のそれぞれに、継承する新しい版を作る。
    pub fn inherit_common(&mut self, cx: &mut Context<Self>) {
        let Some(parent) = self.detail_open().map(|detail| detail.package.clone()) else { return };
        let library = self.model.read(cx).library.clone();
        let mut count = 0;
        let mut failure = None;
        for key in &parent.provenance.sources {
            let Some(package) = self.packages.iter().find(|p| p.key() == *key && !p.is_draft())
            else {
                continue;
            };
            let done = self.packages.iter().any(|other| {
                other.manifest.id == package.manifest.id
                    && other.manifest.extends.as_ref() == Some(&parent.key())
            });
            if done {
                continue;
            }
            match library.inherit(package, &parent, now()) {
                Ok(_) => count += 1,
                Err(error) => failure = Some(error.to_string()),
            }
        }
        let message = failure.unwrap_or_else(|| match count {
            0 => "新しい版は、すでに作ってあります".into(),
            count => {
                format!("{count} 個の新しい版を作りました。それぞれを確かめて承認してください")
            }
        });
        self.model.update(cx, |model, cx| model.say(message, cx));
        self.show_templates(cx);
    }

    pub(super) fn render_common(
        &self,
        popup: &Popup,
        chosen: &BTreeSet<String>,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme;
        let rows: Vec<_> = self
            .sharable()
            .enumerate()
            .map(|(number, package)| {
                let (key, on) = (package.key(), chosen.contains(&package.key()));
                div()
                    .px(px(12.))
                    .py(px(6.))
                    .flex()
                    .items_center()
                    .gap(px(16.))
                    .child(div().flex_1().min_w_0().child(title(package)))
                    .child(switch(("share", number), "ここから取り出す", on, &theme).on_click(
                        Self::act(popup, cx, move |this, _, cx| this.choose_common(&key, cx)),
                    ))
            })
            .collect();
        let lead = "選んだテンプレートのすべてにある決まりを、1つにまとめます";
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(div().px(px(12.)).text_color(theme.sub).child(lead))
            .children(rows)
            .when(chosen.len() > 1, |d| {
                d.child(
                    div().flex().justify_end().child(
                        self.done_button("取り出す").on_click(Self::act(
                            popup,
                            cx,
                            |this, _, cx| this.make_common(cx),
                        )),
                    ),
                )
            })
    }
}
