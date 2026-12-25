//! ソースの上端に出す、検索と置換の帯。

use gpui::{Context, Div, Entity, FocusHandle, Focusable, Role, Subscription, Toggled, Window};
use gpui::{div, prelude::*, px};
use te_core::fixes::protected;
use te_core::index::Span;
use te_core::search::{self, Pattern, Query, Scope};

use super::changes::Source;
use super::popup::Body;
use super::{Cancel, FindPrevious, Root};
use crate::input::{self, Changed, TextInput};
use crate::theme::alpha;
use crate::widgets::{button, glyph, icon, input_box, segment, segments, tip};

/// 帯の中だけで効くキーのため。
pub(super) const CONTEXT: &str = "FindBar";

const SCOPES: [&str; 3] = ["このファイル", "選択した部分", "文書全体"];

pub(super) struct Finder {
    pub(super) open: bool,
    replacing: bool,
    query: Entity<TextInput>,
    to: Entity<TextInput>,
    case: bool,
    regex: bool,
    /// `SCOPES` の番号。
    scope: usize,
    /// 選択した部分。ファイルと、追っている範囲の番号。
    part: Option<(String, u64)>,
    /// 探し始めた場所。文字を打ち直すたびに、ここから探す。
    origin: usize,
    pattern: Option<Pattern>,
    /// 書き方の誤り。
    error: Option<String>,
    /// 置き換えられなかった理由。
    refused: Option<String>,
    found: Vec<(String, Span)>,
    /// `found` を作ったときの、本文と探し方。
    key: Option<Key>,
    _typed: [Subscription; 2],
}

type Key = (Vec<(String, u64)>, Query, Option<Scope>);

/// まとめて置き換えるときの指定。本文が変わったら、ここから作り直す。
#[derive(Clone)]
pub(super) struct Replacing {
    pattern: Pattern,
    to: String,
    scope: usize,
}

impl Finder {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Root>) -> Self {
        let query = cx.new(|cx| TextInput::new("検索", cx));
        let to = cx.new(|cx| TextInput::new("置換後の文字", cx));
        let typed = [
            cx.subscribe_in(&query, window, |this, _, _: &Changed, _, cx| {
                this.search_again(cx);
                this.show_first(cx);
            }),
            cx.subscribe_in(&to, window, |this, _, _: &Changed, _, cx| {
                this.finder.refused = None;
                cx.notify();
            }),
        ];
        Self {
            open: false,
            replacing: false,
            query,
            to,
            case: false,
            regex: false,
            scope: 0,
            part: None,
            origin: 0,
            pattern: None,
            error: None,
            refused: None,
            found: Vec::new(),
            key: None,
            _typed: typed,
        }
    }

    /// 文書を閉じたので、場所を忘れる。
    pub(super) fn forget(&mut self) {
        (self.open, self.part, self.key) = (false, None, None);
        self.scope = 0;
        self.found.clear();
    }
}

impl Root {
    /// 帯を出す。`replacing` なら、置換の行も出す。
    pub fn show_find(&mut self, replacing: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.model.read(cx).project.is_none() {
            return;
        }
        let selection = self.editor.read(cx).selection();
        let current = self.model.read(cx).current.clone();
        let chosen = self.model.read(cx).project.as_ref().and_then(|project| {
            let text = project.document(&current)?.text().get(selection.clone())?;
            (!text.is_empty()).then(|| text.to_owned())
        });
        self.finder.replacing = replacing || self.finder.open && self.finder.replacing;
        self.finder.origin = selection.start;
        let found = self.finder.open && self.current_match(cx).is_some();
        match chosen {
            // 見つけたものを選んだまま押したときは、探す文字を変えない。
            _ if found => {}
            Some(text) if text.contains('\n') => self.choose_part(cx),
            Some(text) => {
                self.finder.regex = false;
                self.finder.query.update(cx, |input, cx| input.set_text(&text, window, cx));
            }
            None => {}
        }
        self.finder.open = true;
        self.finder.query.update(cx, |input, cx| input.select_whole(window, cx));
        window.focus(&self.finder.query.focus_handle(cx), cx);
        self.search_again(cx);
    }

    /// いま選んでいる部分を、探す範囲にする。
    fn choose_part(&mut self, cx: &mut Context<Self>) {
        let selection = self.editor.read(cx).selection();
        self.drop_part(cx);
        self.finder.part = self.model.update(cx, |model, _| {
            let file = model.current.clone();
            let document = model.project.as_mut()?.document_mut(&file)?;
            Some((file, document.pin(selection)))
        });
        self.finder.scope = 1;
    }

    fn drop_part(&mut self, cx: &mut Context<Self>) {
        let Some((file, number)) = self.finder.part.take() else { return };
        self.model.update(cx, |model, _| {
            if let Some(document) = model.project.as_mut().and_then(|p| p.document_mut(&file)) {
                document.unpin(number);
            }
        });
    }

    pub(super) fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finder.open = false;
        self.finder.refused = None;
        self.editor.update(cx, |editor, cx| editor.mark(Vec::new(), cx));
        window.focus(&self.editor.focus_handle(cx), cx);
        cx.notify();
    }

    fn scope_of(&self, scope: usize, cx: &gpui::App) -> Option<Scope> {
        let model = self.model.read(cx);
        Some(match scope {
            0 => Scope::File(model.current.clone()),
            1 => {
                let (file, number) = self.finder.part.as_ref()?;
                let document = model.project.as_ref()?.document(file)?;
                Scope::Part(file.clone(), document.pinned(*number)?)
            }
            _ => Scope::Whole,
        })
    }

    fn search_again(&mut self, cx: &mut Context<Self>) {
        self.finder.key = None;
        self.finder.refused = None;
        self.follow_find(cx);
        cx.notify();
    }

    /// 本文か探し方が変わっていれば、探し直して印を付ける。
    pub(super) fn follow_find(&mut self, cx: &mut Context<Self>) {
        if !self.finder.open {
            return;
        }
        let query = Query {
            text: self.finder.query.read(cx).text().to_owned(),
            case: self.finder.case,
            regex: self.finder.regex,
        };
        let revisions = self.stamp(cx).0;
        let key = (revisions, query, self.scope_of(self.finder.scope, cx));
        if self.finder.key.as_ref() != Some(&key) {
            match Pattern::new(&key.1) {
                Ok(pattern) => (self.finder.pattern, self.finder.error) = (pattern, None),
                Err(error) => (self.finder.pattern, self.finder.error) = (None, Some(error)),
            }
            let project = self.model.read(cx).project.as_ref();
            self.finder.found = match (project, &self.finder.pattern, &key.2) {
                (Some(project), Some(pattern), Some(scope)) => {
                    search::find(project, pattern, scope)
                }
                _ => Vec::new(),
            };
            self.finder.key = Some(key);
        }
        let current = &self.model.read(cx).current;
        let here = self.finder.found.iter().filter(|(file, _)| file == current);
        let marks: Vec<Span> = here.map(|(_, span)| span.clone()).collect();
        self.editor.update(cx, |editor, cx| editor.mark(marks, cx));
    }

    /// 選んでいるものが、何番目に見つかったものか。
    fn current_match(&self, cx: &gpui::App) -> Option<usize> {
        let (selection, current) = (self.editor.read(cx).selection(), &self.model.read(cx).current);
        self.finder.found.iter().position(|(file, span)| file == current && *span == selection)
    }

    /// カーソルから後ろの、最初に見つかったもの。
    fn upcoming(&self, from: usize, cx: &gpui::App) -> usize {
        let model = self.model.read(cx);
        let found = &self.finder.found;
        let here = |(file, span): &(String, Span)| *file == model.current && span.start >= from;
        let order = model.project.as_ref().map(search::files).unwrap_or_default();
        let place = |file: &String| order.iter().position(|known| known == file);
        let now = place(&model.current);
        let later = || found.iter().position(|(file, _)| place(file) > now);
        found.iter().position(here).or_else(later).unwrap_or(0)
    }

    /// 打っている間は、いまのファイルの中だけを見せる。
    fn show_first(&mut self, cx: &mut Context<Self>) {
        if self.finder.found.is_empty() {
            return;
        }
        let at = self.upcoming(self.finder.origin, cx);
        if self.finder.found[at].0 == self.model.read(cx).current {
            self.show_match(at, cx);
        }
    }

    fn show_match(&mut self, at: usize, cx: &mut Context<Self>) {
        let Some((file, span)) = self.finder.found.get(at).cloned() else { return };
        self.model.update(cx, |model, cx| model.show(&file, Some(span), cx));
        cx.notify();
    }

    /// 次か前へ移る。端まで来たら、反対の端から続ける。
    pub fn next_match(&mut self, forward: bool, cx: &mut Context<Self>) {
        self.follow_find(cx);
        self.finder.refused = None;
        let count = self.finder.found.len();
        if !self.finder.open || count == 0 {
            return cx.notify();
        }
        let at = match (self.current_match(cx), forward) {
            (Some(at), true) => (at + 1) % count,
            (Some(at), false) => (at + count - 1) % count,
            (None, true) => self.upcoming(self.model.read(cx).cursor, cx),
            (None, false) => (self.upcoming(self.model.read(cx).cursor, cx) + count - 1) % count,
        };
        self.show_match(at, cx);
        self.finder.origin = self.editor.read(cx).selection().start;
    }

    /// いま選んでいる1つを置き換えて、次へ移る。選んでいなければ、次へ移るだけ。
    pub fn replace_match(&mut self, cx: &mut Context<Self>) {
        self.follow_find(cx);
        let Some(at) = self.current_match(cx) else { return self.next_match(true, cx) };
        let (file, span) = self.finder.found[at].clone();
        let to = self.finder.to.read(cx).text().to_owned();
        let Some(pattern) = self.finder.pattern.clone() else { return };
        let model = self.model.read(cx);
        let Some(document) = model.project.as_ref().and_then(|p| p.document(&file)) else { return };
        let text = document.text();
        let fixed = protected(text, &model.profile, &model.facts);
        let refused = match pattern.check(&to) {
            Err(message) => Some(message),
            Ok(()) if search::touches(&fixed, &span) => {
                Some("テンプレートで変更しないと決められた部分です".into())
            }
            Ok(()) => None,
        };
        if refused.is_some() {
            self.finder.refused = refused;
            return cx.notify();
        }
        let Some(new) = pattern.replaced(text, &span, &to) else { return };
        // 空の所に入れたときは、同じ所をもう一度見つけないように、1字進む。
        let skip = if span.is_empty() {
            text[span.end..].chars().next().map_or(0, char::len_utf8)
        } else {
            0
        };
        let end = span.start + new.len() + skip;
        self.model.update(cx, |model, cx| {
            model.edit(te_core::document::Edit::new(span, new), false, cx);
            model.show(&file, Some(end..end), cx);
        });
        self.next_match(true, cx);
    }

    /// すべての置き換えを、変更の確認に出す。
    pub fn replace_all(&mut self, cx: &mut Context<Self>) {
        self.follow_find(cx);
        let Some(pattern) = self.finder.pattern.clone() else { return };
        let to = self.finder.to.read(cx).text().to_owned();
        let source = Source::Replace(Replacing { pattern, to, scope: self.finder.scope });
        self.finder.refused = self.propose_alone(source, None, cx);
        cx.notify();
    }

    /// 差分だけのポップアップを出す。変えるところがなければ、出さずに理由を返す。
    pub(super) fn propose_alone(
        &mut self,
        source: Source,
        target: Option<(String, Span)>,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let id = self.open_popup(Body::Changes, target, cx);
        self.propose(source, cx);
        let message = self.active_mut().and_then(|popup| popup.message.take());
        if message.is_some() {
            self.finish_popup(id, cx);
        }
        message
    }

    /// `Source::Replace` の差分。
    pub(super) fn replacing(
        &self,
        source: &Replacing,
        cx: &gpui::App,
    ) -> Result<(String, String, super::form::Edits), String> {
        let scope = self.scope_of(source.scope, cx).ok_or("選んだ部分がなくなりました")?;
        let model = self.model.read(cx);
        let plan = model
            .with_rules(|rules| search::replace(rules, &source.pattern, &source.to, &scope))
            .ok_or("文書がありません")??;
        let kept = (plan.kept > 0)
            .then(|| format!("変更しないと決められた部分の {} か所は残します", plan.kept));
        if plan.count == 0 {
            return Err(kept.unwrap_or_else(|| "置き換えるところはありません".into()));
        }
        Ok((format!("{} か所を置換", plan.count), kept.unwrap_or_default(), plan.edits))
    }

    fn find_inputs(&self, cx: &gpui::App) -> [FocusHandle; 2] {
        [self.finder.query.focus_handle(cx), self.finder.to.focus_handle(cx)]
    }

    pub(super) fn render_find(&self, cx: &mut Context<Self>) -> Option<Div> {
        let finder = &self.finder;
        if !finder.open {
            return None;
        }
        let theme = self.theme;
        let toggle = |id: &'static str, sign: &'static str, on: bool| {
            let hover = theme.ink(0.06);
            div()
                .id(id)
                .role(Role::Switch)
                .aria_label(id)
                .aria_toggled(if on { Toggled::True } else { Toggled::False })
                .flex_none()
                .size(px(30.))
                .rounded(px(8.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .when(on, |d| d.bg(alpha(theme.accent, 0.16)).text_color(theme.accent))
                .when(!on, |d| d.hover(move |style| style.bg(hover)))
                .tooltip(tip(id, theme))
                .child(sign)
        };
        let arrow = |id: &'static str, picture: &'static str, key: &'static str| {
            let hover = theme.ink(0.06);
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(id)
                .flex_none()
                .size(px(30.))
                .rounded(px(8.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(move |style| style.bg(hover))
                .tooltip(tip(format!("{id}（{key}）"), theme))
                .child(icon(picture, 11.))
        };
        let count = finder.found.len();
        let place = match self.current_match(cx) {
            Some(at) => format!("{} / {count}", at + 1),
            None if count > 0 => format!("{count} か所"),
            None if finder.pattern.is_some() => "ありません".into(),
            None => String::new(),
        };
        // 選んだ部分があるときだけ、その範囲を出す。
        let selected = !self.editor.read(cx).selection().is_empty();
        let part = finder.part.is_some() || selected && self.current_match(cx).is_none();
        let shown: Vec<usize> = (0..SCOPES.len()).filter(|scope| *scope != 1 || part).collect();
        let on = shown.iter().position(|scope| *scope == finder.scope);
        let scopes = shown.into_iter().map(|scope| {
            segment(("scope", scope), SCOPES[scope], scope == finder.scope, &theme).on_click(
                cx.listener(move |this, _, _, cx| {
                    if scope == 1 && this.finder.part.is_none() {
                        this.choose_part(cx);
                    }
                    this.finder.scope = scope;
                    this.search_again(cx);
                }),
            )
        });
        let scopes = segments("scopes", &theme, on, scopes);
        let error = |text: &Option<String>| {
            let text = text.clone()?;
            Some(div().w_full().px(px(10.)).text_color(theme.danger).child(text))
        };
        Some(
            div()
                .key_context(CONTEXT)
                .flex_none()
                .rounded(px(12.))
                .bg(theme.card)
                .p(px(8.))
                .flex()
                .flex_col()
                .gap(px(8.))
                .on_action(cx.listener(|this, _: &input::Enter, window, cx| {
                    if this.find_inputs(cx)[1].is_focused(window) {
                        this.replace_match(cx);
                    } else {
                        this.next_match(true, cx);
                    }
                }))
                .on_action(cx.listener(|this, _: &FindPrevious, _, cx| this.next_match(false, cx)))
                .on_action(cx.listener(|this, _: &input::Next, window, cx| {
                    this.other_input(window, cx);
                }))
                .on_action(cx.listener(|this, _: &input::Previous, window, cx| {
                    this.other_input(window, cx);
                }))
                .on_action(cx.listener(|this, _: &Cancel, window, cx| this.close_find(window, cx)))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(6.))
                        .child(input_box(&finder.query, &theme, cx).min_w(px(130.)))
                        .child(
                            div()
                                .flex_none()
                                .min_w(px(56.))
                                .text_color(theme.sub)
                                .text_size(px(12.))
                                .child(place),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_none()
                                .child(arrow("前へ", glyph::UP, "Shift+Enter").on_click(
                                    cx.listener(|this, _, _, cx| this.next_match(false, cx)),
                                ))
                                .child(arrow("次へ", glyph::DOWN, "Enter").on_click(
                                    cx.listener(|this, _, _, cx| this.next_match(true, cx)),
                                ))
                                .child(arrow("検索を閉じる", glyph::CLOSE, "Esc").on_click(
                                    cx.listener(|this, _, window, cx| this.close_find(window, cx)),
                                )),
                        )
                        .children(error(&finder.error)),
                )
                .when(finder.replacing, |d| {
                    d.child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(6.))
                            .child(input_box(&finder.to, &theme, cx).min_w(px(130.)))
                            .child(
                                button("replace", "置換", false, &theme)
                                    .on_click(cx.listener(|this, _, _, cx| this.replace_match(cx))),
                            )
                            .child(
                                button("replace-all", "すべて置換", false, &theme)
                                    .on_click(cx.listener(|this, _, _, cx| this.replace_all(cx))),
                            ),
                    )
                })
                .children(error(&finder.refused))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(6.))
                        .child(scopes)
                        .child(toggle("大文字と小文字を区別", "Aa", finder.case).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.finder.case = !this.finder.case;
                                this.search_again(cx);
                            }),
                        ))
                        .child(toggle("正規表現", ".*", finder.regex).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.finder.regex = !this.finder.regex;
                                this.search_again(cx);
                            },
                        ))),
                ),
        )
    }

    fn other_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let [query, to] = self.find_inputs(cx);
        let next = if self.finder.replacing && query.is_focused(window) { to } else { query };
        window.focus(&next, cx);
    }

    /// 通し確認用。帯に入れて、見つかった数を返す。
    #[doc(hidden)]
    pub fn fill_find(
        &mut self,
        (query, to): (&str, &str),
        (case, regex): (bool, bool),
        scope: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> usize {
        (self.finder.case, self.finder.regex, self.finder.scope) = (case, regex, scope);
        self.finder.query.clone().update(cx, |input, cx| input.set_text(query, window, cx));
        self.finder.to.clone().update(cx, |input, cx| input.set_text(to, window, cx));
        self.search_again(cx);
        self.finder.found.len()
    }

    /// 通し確認用。帯が出ているか、選んでいる番号、出している理由。
    #[doc(hidden)]
    pub fn find_state(&self, cx: &gpui::App) -> (bool, Option<usize>, Option<String>) {
        let why = self.finder.error.clone().or(self.finder.refused.clone());
        (self.finder.open, self.current_match(cx), why)
    }
}
