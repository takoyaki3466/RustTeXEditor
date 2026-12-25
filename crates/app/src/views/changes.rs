//! 変更の確認、問題の詳しい説明と直し方、検索、コンパイルの記録。

use gpui::{Context, Div, FontWeight, Window, div, prelude::*, px};
use te_core::diagnostics::{Diagnostic, Origin};
use te_core::document::{self, Hunk};
use te_core::explain::{diagram, explain};
use te_core::fixes::Fix;
use te_core::index::is_tabular;
use te_core::project::{AssetKind, HistoryEntry};
use te_core::rules::Severity;

use super::find::Replacing;
use super::form::{Edits, Task, page_risk};
use super::popup::{Body, Popup};
use super::{PAGE, Root};
use crate::editor::FONT;
use crate::theme::alpha;
use crate::widgets::{button, glyph, icon, input_box, link, row, segment, segments, source};

/// 差分のもと。本文が変わったら、ここから作り直す。
#[derive(Clone)]
pub(super) enum Source {
    /// ポップアップの入力欄や表。
    Body,
    /// この名前の直し方。
    Fix(String),
    /// 前の内容に戻す。
    Restore(HistoryEntry),
    /// 本文に写したコードを、元のファイルから写し直す。
    Refresh,
    /// 見つけたものを、まとめて置き換える。
    Replace(Replacing),
}

/// 確認を待っている変更。
pub struct Proposal {
    pub(super) title: String,
    risk: String,
    package: Option<String>,
    pub(super) edits: Edits,
    files: Vec<(String, Vec<Hunk>)>,
    pub(super) source: Source,
    /// 作ったときの、本文の番号とカーソルの位置。
    pub(super) stamp: Stamp,
}

pub(super) type Stamp = (Vec<(String, u64)>, String, usize);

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
    pub(super) fn stamp(&self, cx: &gpui::App) -> Stamp {
        let model = self.model.read(cx);
        let files = model.project.iter().flat_map(|project| &project.files);
        let revisions = files.map(|(path, file)| (path.clone(), file.document.revision()));
        (revisions.collect(), model.current.clone(), model.cursor)
    }

    /// 変更の前後を作る。直し方と記録のほかは、変更禁止の部分に触れないことを確かめる。
    pub(super) fn make(
        &self,
        popup: &Popup,
        source: Source,
        cx: &gpui::App,
    ) -> Result<Proposal, String> {
        let model = self.model.read(cx);
        let project = model.project.as_ref().ok_or("文書がありません")?;
        let (mut risk, mut package) = (String::new(), None);
        let (title, edits) = match &source {
            Source::Body => match &popup.body {
                Body::Form(form) => {
                    risk = page_risk(form, model);
                    (form.title.clone(), self.edits_of(popup, form, cx)?)
                }
                Body::Grid(grid) => ("表を編集".into(), self.grid_edits(popup, grid, cx)?),
                Body::Formula(board) => {
                    let new = popup.pin.is_none();
                    let title = if new { "数式を入れる" } else { "数式を編集" };
                    (title.into(), self.formula_edits(popup, board.read(cx), cx)?)
                }
                Body::Flow(chart) => {
                    let new = popup.pin.is_none();
                    let title = if new { "フローを入れる" } else { "フローを編集" };
                    (title.into(), self.flow_edits(popup, chart.read(cx), cx)?)
                }
                Body::Works(works) => ("引用を入れる".into(), self.cite_edits(works, cx)?),
                _ => return Err("変えるところはありません".into()),
            },
            Source::Fix(label) => {
                let fixes = match &popup.body {
                    Body::Problem(problem) => model.fixes(problem),
                    _ => self.width_fixes(popup, cx),
                };
                let fix = fixes.into_iter().find(|fix| fix.label == *label);
                let fix = fix.ok_or("この直し方は、もう使えません")?;
                (risk, package) = (fix.risk, fix.package);
                (fix.label, fix.edits)
            }
            Source::Restore(entry) => {
                let edits = project.restore_edits(entry).map_err(|error| {
                    log::error!("戻せない: {error}");
                    "記録を読めないため、戻せません"
                })?;
                if edits.is_empty() {
                    return Err("いまの内容と同じです".into());
                }
                (format!("「{}」の前に戻す", entry.label), edits)
            }
            Source::Refresh => ("コードを写し直す".into(), self.refresh_edits(popup, cx)?),
            Source::Replace(replacing) => {
                let (title, kept, edits) = self.replacing(replacing, cx)?;
                risk = kept;
                (title, edits)
            }
        };
        if matches!(source, Source::Body | Source::Refresh)
            && let Some(Err(message)) = model.with_rules(|rules| rules.allows(&edits))
        {
            return Err(message.to_owned());
        }
        let mut files = Vec::new();
        for (path, edits) in &edits {
            let Some(document) = project.document(path) else { continue };
            let preview = document.preview(edits, 0..document.text().len());
            let preview = preview.map_err(|error| error.to_string())?;
            // 前後の本文から作った差分なので、書き換える所がすべて見える。
            files.push((path.clone(), document::hunks(document.text(), &preview.text)));
        }
        Ok(Proposal { title, risk, package, edits, files, source, stamp: self.stamp(cx) })
    }

    /// 操作中のポップアップの中身を、変更の確認に切り替える。
    pub(super) fn propose(&mut self, source: Source, cx: &mut Context<Self>) {
        let Some(popup) = self.active() else { return };
        let result = self.make(popup, source.clone(), cx);
        let stamp = self.stamp(cx);
        let focus = self.focus.clone();
        let Some(popup) = self.active_mut() else { return };
        match result {
            Ok(proposal) => {
                popup.proposal = Some(proposal);
                popup.message = None;
                popup.refused = None;
                popup.limit = PAGE;
                // 確認を待つ間の入力は、ソースに入れない。
                self.refocus = Some(focus);
            }
            Err(message) => {
                popup.message = Some(message);
                popup.refused = Some((source, stamp));
            }
        }
        cx.notify();
    }

    pub(super) fn render_changes(
        &self,
        popup: &Popup,
        proposal: &Proposal,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme;
        let several = proposal.files.len() > 1;
        let mut blocks = Vec::new();
        let mut left = popup.limit * 2;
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
                more |= hunk.lines.len() > left;
                let lines = hunk.lines.iter().take(left).map(|(side, text)| {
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
                left = left.saturating_sub(hunk.lines.len());
            }
        }
        let package = proposal.package.as_ref().map(|name| format!("{name} を読み込みます"));
        let notes: Vec<String> = package
            .into_iter()
            .chain((!proposal.risk.is_empty()).then(|| proposal.risk.clone()))
            .collect();
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .children(notes.into_iter().map(|note| div().px(px(12.)).child(note)))
            .children(blocks)
            .when(more, |d| d.child(self.more(popup, cx)))
            .child(
                self.footer(popup)
                    .child(button("back", "戻る", false, &theme).on_click(Self::act(
                        popup,
                        cx,
                        |this, _, cx| this.go_back(cx),
                    )))
                    .child(button("accept", "変更を加える", false, &theme).on_click(Self::act(
                        popup,
                        cx,
                        |this, _, cx| this.accept(cx),
                    ))),
            )
    }

    pub fn accept(&mut self, cx: &mut Context<Self>) {
        let stamp = self.stamp(cx);
        let Some(popup) = self.active_mut() else { return };
        let Some(proposal) = &popup.proposal else { return };
        // 見せた差分と違うものは、加えない。
        if proposal.stamp != stamp {
            popup.message = Some("ソースが変わったため、差分を作り直しています".into());
            return cx.notify();
        }
        let (edits, title) = (proposal.edits.clone(), proposal.title.clone());
        let (id, kept) = (popup.id, matches!(proposal.source, Source::Restore(_)));
        // 文献は離れた所に加わるので、書いていた場所にとどまる。
        let inserts = match &popup.body {
            Body::Form(form) => form.task.inserts() || form.task == Task::AddWork,
            Body::Works(_) => true,
            Body::Formula(_) | Body::Flow(_) => popup.pin.is_none(),
            _ => false,
        };
        if !self.model.update(cx, |model, cx| model.apply_at(edits, &title, inserts, cx)) {
            return;
        }
        if kept {
            self.go_back(cx);
        } else {
            self.finish_popup(id, cx);
        }
    }

    // ---- 問題 ----

    pub(super) fn render_problem(
        &self,
        popup: &Popup,
        problem: &Diagnostic,
        cx: &mut Context<Self>,
    ) -> Div {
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
        let fixes = self.model.read(cx).fixes(problem);
        let compiled = matches!(problem.origin, Origin::Compile { .. });
        let known = compiled.then(|| explain(&problem.detail)).flatten();
        // 説明できるときは、TeX の文は記録のほうで見せる。
        let raw = compiled && known.is_none() && problem.rule.starts_with("tex-");
        let detail =
            (raw || !compiled && problem.detail != problem.message).then(|| problem.detail.clone());
        let hint = known.map(|known| known.hint);
        let paged = match problem.rule.as_str() {
            "long-table" => Some(("ページをまたぐ表にする", Task::LongTable)),
            "long-code" => Some(("コードのページ分け", Task::PageCode)),
            _ if problem.message == te_core::diagnostics::LONG_CODE => {
                Some(("コードのページ分け", Task::PageCode))
            }
            _ => None,
        };
        let picture = diagram(problem).and_then(|kind| self.render_diagram(popup, kind, cx));
        let log = problem.log_line.filter(|_| !self.model.read(cx).log.is_empty());
        let facts = [("場所", place), ("見つけた方法", origin), ("規則", problem.rule.clone())];
        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .pb(px(6.))
            .child(
                div()
                    .px(px(12.))
                    .flex()
                    .gap(px(12.))
                    .child(icon(glyph::WARNING, 14.).mt(px(4.)).text_color(color))
                    .child(div().flex_1().min_w_0().child(source(problem.message.clone()))),
            )
            .children(picture)
            .children(detail.filter(|text| !text.is_empty()).map(|text| {
                div().px(px(12.)).when(raw, |d| d.font_family(FONT)).child(source(text))
            }))
            .children(paged.map(|(label, task)| {
                let at = problem.span.as_ref().map_or(0, |span| span.start);
                let file = problem.file.clone().unwrap_or_default();
                row("pages", label.to_owned(), String::new(), &theme).on_click(Self::act(
                    popup,
                    cx,
                    move |this, window, cx| {
                        let place = Some(at..at);
                        this.model.update(cx, |model, cx| model.show(&file, place, cx));
                        this.new_form(task, window, cx);
                    },
                ))
            }))
            .when(hint.is_some() || !fixes.is_empty(), |d| {
                d.child(self.fix_list(popup, hint, fixes, cx))
            })
            .children(log.map(|line| {
                div().px(px(12.)).flex().child(link("log", "TeX の記録を見る", &theme).on_click(
                    Self::act(popup, cx, move |this, _, cx| {
                        this.open_popup(Body::Log(Some(line)), None, cx);
                    }),
                ))
            }))
            .child(div().px(px(12.)).flex().flex_col().gap(px(4.)).text_color(theme.sub).children(
                facts.into_iter().map(|(name, value)| {
                    div()
                        .flex()
                        .gap(px(12.))
                        .child(div().flex_none().w(px(96.)).child(name))
                        .child(div().flex_1().min_w_0().child(value))
                }),
            ))
    }

    fn fix_list(
        &self,
        popup: &Popup,
        hint: Option<&'static str>,
        fixes: Vec<Fix>,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme;
        div()
            .flex()
            .flex_col()
            .child(div().px(px(12.)).font_weight(FontWeight::SEMIBOLD).child("直し方"))
            .children(hint.map(|hint| div().px(px(12.)).pt(px(4.)).child(source(hint))))
            .children(fixes.into_iter().enumerate().map(|(number, fix)| {
                if fix.edits.is_empty() {
                    return div()
                        .px(px(12.))
                        .py(px(9.))
                        .child(fix.label.clone())
                        .child(div().text_color(theme.sub).text_size(px(12.)).child(fix.risk))
                        .into_any_element();
                }
                row(("fix", number), fix.label.clone(), fix.risk.clone(), &theme)
                    .on_click(Self::act(popup, cx, move |this, _, cx| {
                        this.propose(Source::Fix(fix.label.clone()), cx);
                        // 決まりで安全とされた直し方は、確認を挟まない。
                        if fix.safe {
                            this.accept(cx);
                        }
                    }))
                    .into_any_element()
            }))
            .children(
                popup
                    .message
                    .clone()
                    .map(|message| div().px(px(12.)).text_color(theme.danger).child(message)),
            )
    }

    /// 表の幅を収める直し方。
    fn width_fixes(&self, popup: &Popup, cx: &gpui::App) -> Vec<Fix> {
        let model = self.model.read(cx);
        let Some((file, span)) = self.target_of(popup, cx) else { return Vec::new() };
        let index = model.project.as_ref().and_then(|project| project.index(&file));
        let number = index.and_then(|i| i.environments.iter().position(|e| e.span == span));
        let Some(number) = number else { return Vec::new() };
        model
            .with_rules(|rules| {
                let mut fixes = rules.table_fixes(&file, number);
                fixes.retain(|fix| rules.allows(&fix.edits).is_ok());
                fixes
            })
            .unwrap_or_default()
    }

    pub(super) fn render_width(&self, popup: &Popup, cx: &mut Context<Self>) -> Div {
        self.fix_list(popup, None, self.width_fixes(popup, cx), cx)
    }

    // ---- 検索 ----

    pub fn find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_popup(Body::Search, None, cx);
        if let Some(focus) = self.refocus.take() {
            window.focus(&focus, cx);
        }
    }

    pub fn set_kind(&mut self, kind: usize, cx: &mut Context<Self>) {
        self.kind = kind;
        for popup in &mut self.popups {
            if matches!(popup.body, Body::Search) {
                popup.limit = PAGE;
            }
        }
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

    pub(super) fn render_search(&self, popup: &Popup, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let hits = self.hits(cx);
        let more = hits.len() > popup.limit;
        let rows: Vec<_> = hits
            .into_iter()
            .take(popup.limit)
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
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(div().px(px(12.)).flex().child(input_box(&self.query, &theme, cx)))
            .child(div().px(px(12.)).flex().child(segments(
                "kinds",
                &theme,
                Some(self.kind),
                KINDS.into_iter().enumerate().map(|(number, name)| {
                    segment(("kind", number), name, number == self.kind, &theme)
                        .on_click(cx.listener(move |this, _, _, cx| this.set_kind(number, cx)))
                }),
            )))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .children(rows)
                    .when(more, |d| d.child(self.more(popup, cx))),
            )
    }

    // ---- 記録 ----

    pub(super) fn render_log(
        &self,
        popup: &Popup,
        line: Option<usize>,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme;
        let lines: Vec<&str> = self.model.read(cx).log.lines().collect();
        let text = |lines: &[&str]| source(lines.join("\n"));
        let body = || div().px(px(12.)).pb(px(8.)).font_family(FONT).text_size(px(12.));
        if let Some(line) = line.filter(|line| *line < lines.len()) {
            let from = line.saturating_sub(4 + popup.limit - PAGE);
            let to = (line + 1 + popup.limit / 2).min(lines.len());
            let shown = body()
                .when(from < line, |d| d.child(text(&lines[from..line])))
                .child(
                    div()
                        .mx(px(-6.))
                        .px(px(6.))
                        .rounded(px(6.))
                        .bg(alpha(theme.danger, 0.14))
                        .child(text(&lines[line..=line])),
                )
                .when(line + 1 < to, |d| d.child(text(&lines[line + 1..to])));
            let more = from > 0 || to < lines.len();
            return div().child(shown).when(more, |d| d.child(self.more(popup, cx)));
        }
        // 大きな記録は、終わりのほうに結果がある。
        let skipped = lines.len().saturating_sub(popup.limit * 2);
        let shown = body().child(text(&lines[skipped..]));
        div().when(skipped > 0, |d| d.child(self.more(popup, cx))).child(shown)
    }
}
