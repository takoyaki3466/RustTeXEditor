//! 変更の確認、問題の詳しい説明と直し方、検索、コンパイルの記録。

use gpui::{Context, Div, Window, div, prelude::*, px};
use te_core::diagnostics::{Diagnostic, Origin};
use te_core::document::{self, Hunk};
use te_core::fixes::Fix;
use te_core::index::is_tabular;
use te_core::project::AssetKind;
use te_core::rules::Severity;

use super::form::Edits;
use super::{Root, Side};
use crate::editor::FONT;
use crate::theme::alpha;
use crate::widgets::{button, glyph, icon, input_box, link, row, segment, segments, source};

/// 確認を待っている変更。
pub struct Proposal {
    title: String,
    risk: String,
    package: Option<String>,
    pub(super) edits: Edits,
    files: Vec<(String, Vec<Hunk>)>,
    /// 見せたときの本文の番号。
    revisions: Vec<Option<u64>>,
}

impl Proposal {
    pub(super) fn new(title: String, edits: Edits) -> Self {
        Self {
            title,
            risk: String::new(),
            package: None,
            edits,
            files: Vec::new(),
            revisions: Vec::new(),
        }
    }

    fn from_fix(fix: &Fix) -> Self {
        Self {
            title: fix.label.clone(),
            risk: fix.risk.clone(),
            package: fix.package.clone(),
            edits: fix.edits.clone(),
            files: Vec::new(),
            revisions: Vec::new(),
        }
    }
}

const KINDS: [&str; 8] = ["見出し", "図", "表", "数式", "ラベル", "URL", "コード", "ファイル"];

/// 一覧にない番号は、最初の種類にする。
pub(super) fn known_kind(kind: usize) -> usize {
    if kind < KINDS.len() { kind } else { 0 }
}

struct Hit {
    label: String,
    detail: String,
    file: String,
    span: Option<std::ops::Range<usize>>,
}

impl Root {
    /// 変更の前後を見せる。`checked` なら、変更禁止の部分に触れないことを確かめる。
    pub(super) fn propose(
        &mut self,
        mut proposal: Proposal,
        checked: bool,
        cx: &mut Context<Self>,
    ) {
        let model = self.model.read(cx);
        let Some(project) = &model.project else { return };
        let mut problem = None;
        if checked
            && let Some(Err(message)) = model.with_rules(|rules| rules.allows(&proposal.edits))
        {
            problem = Some(message.to_owned());
        }
        for (path, edits) in &proposal.edits {
            let Some(document) = project.document(path) else { continue };
            let length = document.text().len();
            match document.preview(edits, 0..length) {
                Ok(preview) => {
                    // 前後の本文から作った差分なので、書き換える所がすべて見える。
                    let hunks = document::hunks(document.text(), &preview.text);
                    proposal.files.push((path.clone(), hunks));
                }
                Err(error) => problem = Some(error.to_string()),
            }
        }
        if let Some(message) = problem {
            return self.model.update(cx, |model, cx| model.say(message, cx));
        }
        proposal.revisions = self.revisions(&proposal.edits, cx);
        self.go_to(Side::Changes(proposal), cx);
    }

    pub(super) fn render_changes(&self, proposal: &Proposal, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let several = proposal.files.len() > 1;
        let mut blocks = Vec::new();
        let mut left = self.limit * 10;
        let mut more = false;
        for (path, hunks) in &proposal.files {
            if several {
                blocks.push(div().px(px(12.)).pt(px(8.)).child(path.clone()));
            }
            for hunk in hunks {
                if left == 0 {
                    more = true;
                    break;
                }
                left = left.saturating_sub(hunk.lines.len());
                let lines = hunk.lines.iter().map(|(side, text)| {
                    let (mark, back) = match side {
                        document::Side::Same => (" ", None),
                        document::Side::Removed => ("−", Some(alpha(theme.danger, 0.14))),
                        document::Side::Added => ("+", Some(alpha(theme.accent, 0.14))),
                    };
                    div()
                        .flex()
                        .gap(px(8.))
                        .px(px(10.))
                        .py(px(1.))
                        .when_some(back, |d, back| d.bg(back))
                        .child(div().flex_none().w(px(10.)).text_color(theme.sub).child(mark))
                        .child(div().flex_1().min_w_0().child(source(text.clone())))
                });
                blocks.push(
                    div()
                        .flex_none()
                        .rounded(px(10.))
                        .overflow_hidden()
                        .bg(theme.ink(0.03))
                        .py(px(6.))
                        .font_family(FONT)
                        .children(lines),
                );
            }
        }
        let package = proposal.package.as_ref().map(|name| format!("{name} を読み込みます"));
        let notes: Vec<String> = package
            .into_iter()
            .chain((!proposal.risk.is_empty()).then(|| proposal.risk.clone()))
            .collect();
        self.panel(proposal.title.clone(), cx)
            .children(notes.into_iter().map(|note| div().px(px(12.)).child(note)))
            .child(
                div()
                    .id("changes")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .children(blocks)
                    .when(more, |d| d.child(self.more(cx))),
            )
            .child(
                div().flex().justify_end().child(
                    button("accept", "変更する", true, &theme)
                        .on_click(cx.listener(|this, _, _, cx| this.accept(cx))),
                ),
            )
    }

    fn revisions(&self, edits: &Edits, cx: &gpui::App) -> Vec<Option<u64>> {
        let project = self.model.read(cx).project.as_ref();
        edits.keys().map(|path| Some(project?.document(path)?.revision())).collect()
    }

    pub fn accept(&mut self, cx: &mut Context<Self>) {
        let Side::Changes(proposal) = &self.side else { return };
        // 見せた差分と違うものは、加えない。
        if proposal.revisions != self.revisions(&proposal.edits, cx) {
            let message = "ソースが変わりました。もう一度開いてください";
            return self.model.update(cx, |model, cx| model.say(message, cx));
        }
        let (edits, title) = (proposal.edits.clone(), proposal.title.clone());
        let file = self.model.read(cx).current.clone();
        let at = edits
            .get(&file)
            .or(edits.values().next())
            .and_then(|e| e.first())
            .map(|e| e.range.start);
        let target = if edits.contains_key(&file) {
            file
        } else {
            edits.keys().next().cloned().unwrap_or_default()
        };
        let done = self.model.update(cx, |model, cx| {
            let done = model.apply(edits, &title, cx);
            if done && let Some(at) = at {
                model.show(&target, Some(at..at), cx);
            }
            done
        });
        if done {
            self.show_pdf(cx);
        }
        cx.notify();
    }

    // ---- 問題 ----

    pub(super) fn fixes_for(&self, problem: &Diagnostic, cx: &gpui::App) -> Vec<Fix> {
        self.model.read(cx).fixes(problem)
    }

    pub(super) fn render_problem(&self, problem: &Diagnostic, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let color = if problem.severity == Severity::Error { theme.danger } else { theme.warning };
        let place = match (&problem.file, problem.line) {
            (Some(file), Some(line)) => format!("{file} の {} 行目", line + 1),
            (Some(file), None) => file.clone(),
            _ => "場所はわかりません".to_owned(),
        };
        let origin = match &problem.origin {
            Origin::Static => "ソースの検査".to_owned(),
            Origin::Compile { .. } => "TeX の記録".to_owned(),
            Origin::Template(key) => {
                let name = self.model.read(cx).package.as_ref().map(|p| p.manifest.name.clone());
                format!("テンプレート「{}」（{key}）", name.unwrap_or_default())
            }
        };
        let fixes = self.fixes_for(problem, cx);
        let detail = (problem.detail != problem.message).then(|| problem.detail.clone());
        let facts = [("場所", place), ("見つけた方法", origin), ("規則", problem.rule.clone())];
        self.panel("問題", cx).child(
            div()
                .id("problem-detail")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(14.))
                .child(
                    div()
                        .px(px(12.))
                        .flex()
                        .gap(px(12.))
                        .child(icon(glyph::WARNING, 14.).mt(px(4.)).text_color(color))
                        .child(div().flex_1().min_w_0().child(source(problem.message.clone()))),
                )
                .children(detail.filter(|text| !text.is_empty()).map(|text| {
                    let raw = matches!(problem.origin, Origin::Compile { .. });
                    div().px(px(12.)).when(raw, |d| d.font_family(FONT)).child(source(text))
                }))
                .when(!fixes.is_empty(), |d| d.child(self.fix_list(fixes, cx)))
                .child(
                    div().px(px(12.)).flex().flex_col().gap(px(4.)).text_color(theme.sub).children(
                        facts.into_iter().map(|(name, value)| {
                            div()
                                .flex()
                                .gap(px(12.))
                                .child(div().flex_none().w(px(96.)).child(name))
                                .child(div().flex_1().min_w_0().child(value))
                        }),
                    ),
                ),
        )
    }

    fn fix_list(&self, fixes: Vec<Fix>, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        div().flex().flex_col().child(div().px(px(12.)).child("直し方")).children(
            fixes.into_iter().enumerate().map(|(number, fix)| {
                if fix.edits.is_empty() {
                    return div()
                        .px(px(12.))
                        .py(px(9.))
                        .child(fix.label.clone())
                        .child(div().text_color(theme.sub).text_size(px(12.)).child(fix.risk))
                        .into_any_element();
                }
                row(("fix", number), fix.label.clone(), fix.risk.clone(), &theme)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if fix.safe {
                            // 決まりで安全とされた直し方は、確認を挟まない。
                            let (edits, label) = (fix.edits.clone(), fix.label.clone());
                            this.model.update(cx, |model, cx| model.apply(edits, &label, cx));
                            this.show_pdf(cx);
                            cx.notify();
                        } else {
                            this.propose(Proposal::from_fix(&fix), false, cx);
                        }
                    }))
                    .into_any_element()
            }),
        )
    }

    /// 表の幅を収める直し方。
    pub(super) fn render_width(
        &self,
        file: &str,
        environment: usize,
        revision: u64,
        cx: &mut Context<Self>,
    ) -> Div {
        let model = self.model.read(cx);
        let document = model.project.as_ref().and_then(|project| project.document(file));
        // 本文が変わっていれば、番号が別の表を指すおそれがある。
        if document.is_none_or(|document| document.revision() != revision) {
            let message = "ソースが変わりました。もう一度開いてください";
            return self.panel("表の幅を収める", cx).child(div().px(px(12.)).child(message));
        }
        let fixes = model
            .with_rules(|rules| {
                let mut fixes = rules.table_fixes(file, environment);
                fixes.retain(|fix| rules.allows(&fix.edits).is_ok());
                fixes
            })
            .unwrap_or_default();
        self.panel("表の幅を収める", cx).child(self.fix_list(fixes, cx))
    }

    // ---- 検索 ----

    pub fn find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = gpui::Focusable::focus_handle(self.query.read(cx), cx);
        self.go_to(Side::Search, cx);
        window.focus(&focus, cx);
    }

    pub fn set_kind(&mut self, kind: usize, cx: &mut Context<Self>) {
        self.kind = kind;
        self.limit = super::PAGE;
        cx.notify();
    }

    fn hits(&self, cx: &gpui::App) -> Vec<Hit> {
        let model = self.model.read(cx);
        let Some(project) = &model.project else { return Vec::new() };
        let mut hits = Vec::new();
        let mut paths = project.reachable();
        if paths.is_empty() {
            paths = project.files.keys().cloned().collect();
        }
        let mut used = std::collections::HashSet::new();
        for path in &paths {
            let (Some(index), Some(document)) = (project.index(path), project.document(path))
            else {
                continue;
            };
            let text = document.text();
            used.extend(project.relations_of(path).into_iter().filter_map(|r| r.target));
            let mut add = |label: String, detail: String, span: std::ops::Range<usize>| {
                let line = document.line_of(span.start.min(text.len())) + 1;
                let place = format!("{path} の {line} 行目");
                let detail = if detail.is_empty() { place } else { format!("{place}、{detail}") };
                let label = label.split_whitespace().collect::<Vec<_>>().join(" ");
                hits.push(Hit { label, detail, file: path.clone(), span: Some(span) });
            };
            let get =
                |span: &std::ops::Range<usize>| text.get(span.clone()).unwrap_or("").to_owned();
            let caption = |number: usize| {
                let call = index.captions.iter().find(|call| call.environment == Some(number));
                call.and_then(|call| call.required(0)).map(|argument| get(&argument.span))
            };
            let floats = |names: &[String]| {
                (0..index.environments.len())
                    .filter(|number| names.contains(&index.environments[*number].name))
                    .collect::<Vec<_>>()
            };
            match KINDS[self.kind] {
                "見出し" => index
                    .headings
                    .iter()
                    .for_each(|h| add(get(&h.title), String::new(), h.span.clone())),
                "図" => {
                    for number in floats(&project.syntax().figures) {
                        let span = index.environments[number].span.clone();
                        add(caption(number).unwrap_or("題のない図".into()), String::new(), span);
                    }
                }
                "表" => {
                    for table in te_core::table::tables(text, &index) {
                        let environment = &index.environments[table.environment];
                        if !is_tabular(&environment.name) || environment.name == "array" {
                            continue;
                        }
                        let float = index.ancestor(environment.parent, |name| {
                            project.syntax().tables.iter().any(|known| known == name)
                        });
                        let title = float.and_then(&caption).unwrap_or("題のない表".into());
                        let size = if table.is_editable() {
                            format!("{} 行 {} 列", table.rows.len(), table.columns.len())
                        } else {
                            table.name.clone()
                        };
                        add(title, size, environment.span.clone());
                    }
                }
                "数式" => {
                    for math in
                        index.math.iter().filter(|m| m.kind != te_core::index::MathKind::Inline)
                    {
                        let label = index.labels.iter().find(|l| {
                            math.span.start <= l.span.start && l.span.end <= math.span.end
                        });
                        let label = label.map(|l| l.name.clone()).unwrap_or_default();
                        add(get(&math.body), label, math.span.clone());
                    }
                }
                "ラベル" => {
                    for label in &index.labels {
                        let count: usize = paths
                            .iter()
                            .filter_map(|path| project.index(path))
                            .map(|i| i.references.iter().filter(|r| r.name == label.name).count())
                            .sum();
                        add(
                            label.name.clone(),
                            format!("参照 {count} か所"),
                            label.name_span.clone(),
                        );
                    }
                }
                "URL" => {
                    for call in &index.urls {
                        if let Some(argument) = call.required(0) {
                            add(get(&argument.span), String::new(), call.span.clone());
                        }
                    }
                }
                "コード" => {
                    for call in &index.inputs {
                        if matches!(call.name.as_str(), "lstinputlisting" | "inputminted") {
                            add(get(&call.span), String::new(), call.span.clone());
                        }
                    }
                    for environment in
                        index.environments.iter().filter(|e| te_core::index::is_code(&e.name))
                    {
                        let first = get(&environment.body);
                        let first = first
                            .lines()
                            .find(|line| !line.trim().is_empty())
                            .unwrap_or("")
                            .to_owned();
                        add(first, String::new(), environment.span.clone());
                    }
                }
                _ => {}
            }
        }
        if KINDS[self.kind] == "ファイル" {
            for path in project.files.keys() {
                let idle = !paths.contains(path) && !used.contains(path);
                let detail = if idle { "読み込まれていません" } else { "" };
                hits.push(Hit {
                    label: path.clone(),
                    detail: detail.into(),
                    file: path.clone(),
                    span: Some(0..0),
                });
            }
            let root = project.root().map(|root| format!("{}.pdf", root.trim_end_matches(".tex")));
            for asset in project
                .assets
                .iter()
                .filter(|a| matches!(a.kind, AssetKind::Image | AssetKind::Code))
            {
                if Some(&asset.path) == root.as_ref() {
                    continue;
                }
                // 使っている所があれば、そこへ移れるようにする。
                let place = paths.iter().find_map(|path| {
                    let relation = project
                        .relations_of(path)
                        .into_iter()
                        .find(|r| r.target.as_ref() == Some(&asset.path))?;
                    Some((path.clone(), relation.span))
                });
                let detail = if place.is_none() { "使われていません" } else { "" };
                let (file, span) =
                    place.map_or((String::new(), None), |(file, span)| (file, Some(span)));
                hits.push(Hit { label: asset.path.clone(), detail: detail.into(), file, span });
            }
        }
        let query = self.query.read(cx).text().trim().to_lowercase();
        hits.retain(|hit| {
            hit.label.to_lowercase().contains(&query) || hit.detail.to_lowercase().contains(&query)
        });
        hits
    }

    pub(super) fn render_search(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let hits = self.hits(cx);
        let more = hits.len() > self.limit;
        let rows: Vec<_> = hits
            .into_iter()
            .take(self.limit)
            .enumerate()
            .map(|(number, hit)| {
                row(("hit", number), hit.label, hit.detail, &theme).on_click(cx.listener(
                    move |this, _, window, cx| {
                        let Some(span) = hit.span.clone() else { return };
                        this.model.update(cx, |model, cx| {
                            model.show(&hit.file, Some(span.start..span.start), cx);
                        });
                        window.focus(&gpui::Focusable::focus_handle(this.editor.read(cx), cx), cx);
                    },
                ))
            })
            .collect();
        self.panel("検索", cx)
            .child(div().px(px(12.)).flex().child(input_box(&self.query, &theme, cx)))
            .child(div().px(px(12.)).flex().child(segments(&theme).flex_wrap().children(
                KINDS.into_iter().enumerate().map(|(number, name)| {
                    segment(("kind", number), name, number == self.kind, &theme)
                        .on_click(cx.listener(move |this, _, _, cx| this.set_kind(number, cx)))
                }),
            )))
            .child(
                div()
                    .id("hits")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .children(rows)
                    .when(more, |d| d.child(self.more(cx))),
            )
    }

    /// 長い一覧の続き。
    pub(super) fn more(&self, cx: &mut Context<Self>) -> Div {
        div().p(px(12.)).child(link("more", "さらに表示", &self.theme).on_click(cx.listener(
            |this, _, _, cx| {
                this.limit += super::PAGE;
                cx.notify();
            },
        )))
    }

    // ---- 記録 ----

    pub(super) fn render_log(&self, cx: &mut Context<Self>) -> Div {
        let log = &self.model.read(cx).log;
        // 大きな記録は、終わりのほうに結果がある。
        let lines: Vec<&str> = log.lines().collect();
        let skipped = lines.len().saturating_sub(self.limit * 20);
        let text = lines[skipped..].join("\n");
        self.panel("TeX の記録", cx).when(skipped > 0, |d| d.child(self.more(cx))).child(
            div()
                .id("log")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px(px(12.))
                .font_family(FONT)
                .text_size(px(12.))
                .child(source(text)),
        )
    }
}
