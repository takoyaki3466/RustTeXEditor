//! 図・表・数式・コード・URL などの入力欄。入れた内容は、変更の確認を通してからソースに入る。

use std::collections::BTreeMap;
use std::ops::{Range, RangeInclusive};
use std::path::{Path, PathBuf};

use gpui::{Context, Div, Entity, PathPromptOptions, Window, div, prelude::*, px};
use te_core::bibliography::{self, Kind};
use te_core::code::{self, Language, Look, Style};
use te_core::document::Edit;
use te_core::figure::{self, Content, Size};
use te_core::fixes;
use te_core::index::Index;
use te_core::insert::{self, Shape};
use te_core::outline::{self, Formula};
use te_core::pages::{self, Listing, LongTable, Paging, Repeat};
use te_core::project::AssetKind;
use te_core::project::is_image;
use te_core::rules::{Action, CodeBackend, Placement, Punctuation};
use te_core::url::{self, Mode};

use super::changes::Source;
use super::popup::{Body, Popup};
use super::works;
use super::{PAGE, Root};
use crate::input::TextInput;
use crate::widgets::{button, drawing, input_box, link, segment, segments, switch};

pub(super) type Edits = BTreeMap<String, Vec<Edit>>;

pub(super) enum Control {
    Text(Entity<TextInput>),
    Choice(Vec<String>, usize),
    Switch(bool),
    /// ファイルやラベルの一覧。
    List(Vec<String>, Option<usize>),
}

pub(super) struct Field {
    key: &'static str,
    label: &'static str,
    control: Control,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Task {
    Figure,
    Table,
    Formula,
    Code,
    Url,
    Reference,
    Heading,
    Punctuation,
    EditHeading,
    EditFloat,
    EditCode,
    /// 表を、ページをまたげる形に変える。
    LongTable,
    /// コードの、ページのまたぎ方。
    PageCode,
    /// 文献の一覧を出す。
    Cite,
    AddWork,
    EditWork,
}

impl Task {
    pub(super) const INSERT: [(Self, &'static str, &'static str); 8] = [
        (Self::Figure, "図", drawing::FIGURE),
        (Self::Table, "表", drawing::TABLE),
        (Self::Formula, "数式", drawing::FORMULA),
        (Self::Code, "コード", drawing::CODE),
        (Self::Url, "URL", drawing::LINK),
        (Self::Heading, "見出し", drawing::HEADING),
        (Self::Reference, "参照", drawing::REFERENCE),
        (Self::Cite, "文献", drawing::BOOKS),
    ];

    /// カーソルの位置に新しく入れるもの。
    pub(super) fn inserts(self) -> bool {
        Self::INSERT.iter().any(|(task, ..)| *task == self)
    }
}

pub struct Form {
    pub(super) title: String,
    pub(super) task: Task,
    fields: Vec<Field>,
    /// 開いたときの欄の値。
    initial: Vec<String>,
}

impl Form {
    pub(super) fn is_filled(&self, cx: &gpui::App) -> bool {
        values(&self.fields, cx) != self.initial
    }

    /// 出ている入力欄を、上から順に。
    pub(super) fn inputs(&self, cx: &gpui::App) -> Vec<gpui::FocusHandle> {
        self.fields
            .iter()
            .filter(|field| self.is_shown(field))
            .filter_map(|field| match &field.control {
                Control::Text(input) => Some(gpui::Focusable::focus_handle(input.read(cx), cx)),
                _ => None,
            })
            .collect()
    }

    pub(super) fn text(&self, key: &str, cx: &gpui::App) -> String {
        self.fields
            .iter()
            .find(|field| field.key == key)
            .and_then(|field| match &field.control {
                Control::Text(input) => Some(input.read(cx).text().trim().to_owned()),
                Control::List(items, at) => items.get((*at)?).cloned(),
                _ => None,
            })
            .unwrap_or_default()
    }

    pub(super) fn choice(&self, key: &str) -> usize {
        self.fields.iter().find(|field| field.key == key).map_or(0, |field| match &field.control {
            Control::Choice(_, at) => *at,
            Control::Switch(on) => usize::from(*on),
            Control::List(_, at) => at.unwrap_or(0),
            Control::Text(_) => 0,
        })
    }

    fn has(&self, key: &str) -> bool {
        self.fields.iter().any(|field| field.key == key)
    }

    /// 選んだものに関係のない欄は出さない。
    fn is_shown(&self, field: &Field) -> bool {
        let mode = self.choice("mode");
        match (self.task, field.key) {
            // 選ぶものが1つなら、聞かない。
            _ if matches!(&field.control, Control::Choice(options, _) if options.len() < 2) => {
                false
            }
            (Task::Url, "label") => mode == 1,
            (Task::Url, "key" | "title" | "author" | "visited") => mode == 2,
            (Task::AddWork, key) if key != "mode" && key != "key" => {
                Kind::ALL[mode.min(3)].0.fields().contains(&key)
            }
            (Task::PageCode, "closed") => mode == 0,
            (Task::PageCode, "ranges") => mode == 2,
            (Task::Formula, "label") => mode >= 2,
            (Task::Code | Task::EditCode, "look" | "numbers" | "frame" | "size") => {
                self.choice("style") == 1
            }
            _ => true,
        }
    }
}

fn values(fields: &[Field], cx: &gpui::App) -> Vec<String> {
    let value = |field: &Field| match &field.control {
        Control::Text(input) => input.read(cx).text().to_owned(),
        Control::Choice(_, at) => at.to_string(),
        Control::Switch(on) => on.to_string(),
        Control::List(items, at) => at.and_then(|at| items.get(at).cloned()).unwrap_or_default(),
    };
    fields.iter().map(value).collect()
}

/// 番号を付けて並べた置き方。
const PLACES: [(Placement, &str); 3] = [
    (Placement::Near, "近くに置く"),
    (Placement::Barrier, "次の節へ送らない"),
    (Placement::Fixed, "この位置に固定"),
];

pub(super) const LOOKS: [(Look, &str); 3] =
    [(Look::Report, "標準"), (Look::Color, "カラー"), (Look::Mono, "白黒")];
const SIZES: [&str; 3] = ["small", "footnotesize", "scriptsize"];

pub(super) fn number(text: &str) -> Option<f32> {
    text.trim().parse::<f32>().ok().filter(|value| value.is_finite())
}

impl Root {
    fn field(
        key: &'static str,
        label: &'static str,
        value: &str,
        hint: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Field {
        let input = cx.new(|cx| TextInput::new(hint, cx));
        input.update(cx, |input, cx| input.set_text(value, window, cx));
        Field { key, label, control: Control::Text(input) }
    }

    pub(super) fn new_form(&mut self, task: Task, window: &mut Window, cx: &mut Context<Self>) {
        self.model.update(cx, |model, _| model.check());
        if task == Task::Cite {
            return self.show_works(cx);
        }
        let model = self.model.read(cx);
        let Some(project) = &model.project else { return };
        let Some(document) = project.document(&model.current) else { return };
        let Some(index) = project.index(&model.current) else { return };
        let file = model.current.clone();
        let selection = self.editor.read(cx).selection();
        let length = document.text().len();
        let selected = selection.start.min(length)..selection.end.min(length);
        let cursor = selected.start;
        // 直す対象、または置き換える範囲。なければ、変更を加えるときのカーソルに入れる。
        let mut target = None;
        let assets = |kind: AssetKind| -> Vec<String> {
            let found = project.assets.iter().filter(|asset| asset.kind == kind);
            let root = project.root().map(|r| r.trim_end_matches(".tex").to_owned() + ".pdf");
            found.map(|a| a.path.clone()).filter(|path| Some(path) != root.as_ref()).collect()
        };
        let text = document.text().to_owned();
        let choice = |key, label, options: &[&str], at| Field {
            key,
            label,
            control: Control::Choice(options.iter().map(|o| (*o).to_owned()).collect(), at),
        };
        let toggle = |key, label, on| Field { key, label, control: Control::Switch(on) };
        let places: Vec<(Placement, &str)> = {
            let known = figure::placements(&model.profile, &model.facts);
            PLACES.into_iter().filter(|(method, _)| known.contains_key(method)).collect()
        };
        let place_names: Vec<&str> = places.iter().map(|(_, name)| *name).collect();
        let mut fields = Vec::new();
        let title;
        match task {
            Task::Figure => {
                title = "図を入れる".to_owned();
                let images = assets(AssetKind::Image);
                let first = (!images.is_empty()).then_some(0);
                fields.push(Field {
                    key: "file",
                    label: "画像",
                    control: Control::List(images, first),
                });
                fields.push(Self::field("caption", "題", "", "", window, cx));
                fields.push(Self::field("width", "幅（%）", "80", "", window, cx));
                if place_names.len() > 1 {
                    fields.push(choice("place", "置き方", &place_names, 0));
                }
            }
            Task::Table => {
                title = "表を入れる".to_owned();
                fields.push(Self::field("caption", "題", "", "", window, cx));
                fields.push(Self::field("rows", "行", "3", "", window, cx));
                fields.push(Self::field("columns", "列", "3", "", window, cx));
            }
            Task::Formula => {
                title = "数式を入れる".to_owned();
                fields.push(choice("mode", "形", &["文中", "独立", "番号つき", "複数行"], 2));
                fields.push(Self::field("label", "ラベル", "", "eq:名前", window, cx));
            }
            Task::Code => {
                title = "コードを入れる".to_owned();
                let (backend, outside) = code_rule(&model.profile, &model.facts);
                let codes = assets(AssetKind::Code);
                let first = (!codes.is_empty()).then_some(0);
                fields.push(Field {
                    key: "file",
                    label: "ファイル",
                    control: Control::List(codes, first),
                });
                fields.push(Self::field("lines", "行", "", "すべて（例：3-20）", window, cx));
                if outside {
                    fields.push(choice("copy", "載せ方", &["ファイルを読み込む", "本文に写す"], 0));
                }
                fields.push(Self::field("caption", "題", "", "", window, cx));
                if backend == CodeBackend::Listings {
                    fields.push(choice("style", "見た目", &["文書のまま", "言語ごとに決める"], 0));
                    style_fields(&mut fields, &Style::default());
                }
            }
            Task::EditCode => {
                let call = index.inputs.iter().find(|call| {
                    call.name == "lstinputlisting"
                        && call.span.start <= cursor
                        && cursor <= call.span.end
                });
                let Some(call) = call else { return };
                target = Some(call.span.clone());
                title = "コードの見た目".to_owned();
                fields.push(choice("style", "見た目", &["文書のまま", "言語ごとに決める"], 1));
                style_fields(&mut fields, &Style::default());
            }
            Task::LongTable => {
                let Some(float) = index.ancestor(index.environment_at(cursor), |n| n == "table")
                else {
                    return;
                };
                target = Some(index.environments[float].span.clone());
                title = "ページをまたぐ表にする".to_owned();
                fields.push(Self::field("heads", "見出しの行", "1", "", window, cx));
                fields.push(choice("repeat", "次のページの題", &["なし", "同じ題", "（続き）"], 0));
                fields.push(toggle("rule", "切れ目にも罫線", true));
            }
            Task::PageCode => {
                let Some(listing) = pages::listing_at(&text, &index, cursor) else { return };
                let last = last_line(model, &listing);
                let parts = last.map_or(String::new(), |last| {
                    let mut parts = Vec::new();
                    let mut from = listing.first;
                    while from <= last {
                        let to = (from + 39).min(last);
                        parts.push(format!("{from}-{to}"));
                        from = to + 1;
                    }
                    parts.join(", ")
                });
                target = Some(listing.span);
                title = "コードのページ分け".to_owned();
                fields.push(choice("mode", "分け方", &["続ける", "まとめる", "行で分ける"], 0));
                fields.push(toggle("closed", "切れ目でも枠を閉じる", false));
                fields.push(Self::field("ranges", "行の範囲", &parts, "1-40, 41-80", window, cx));
            }
            Task::Url => {
                title = "URLを入れる".to_owned();
                let pasted = self.pasted.take().filter(|span| {
                    text.get(span.clone()).is_some_and(|t| url::only_url(t).is_some())
                });
                let known = pasted.unwrap_or(selected.clone());
                let value =
                    text.get(known.clone()).and_then(url::only_url).unwrap_or("").to_owned();
                if !value.is_empty() {
                    target = Some(known);
                }
                fields.push(Self::field("url", "URL", &value, "https://", window, cx));
                fields.push(Field {
                    key: "mode",
                    label: "書き方",
                    control: Control::List(
                        ["そのまま見せる", "文字にリンク", "参考文献", "普通の文字"]
                            .map(str::to_owned)
                            .to_vec(),
                        Some(0),
                    ),
                });
                // 句読点や括弧が URL の一部か、見ただけではわからないとき。
                let endings: Vec<String> =
                    url::endings(&value).iter().map(|s| (*s).to_owned()).collect();
                if endings.len() > 1 {
                    fields.push(Field {
                        key: "end",
                        label: "URL の終わり",
                        control: Control::List(endings, Some(0)),
                    });
                }
                fields.push(Self::field("label", "見せる文字", "", "", window, cx));
                fields.push(Self::field("key", "文献の名前", "", "自動", window, cx));
                fields.push(Self::field("title", "ページ名", "", "", window, cx));
                fields.push(Self::field("author", "組織名", "", "", window, cx));
                fields.push(Self::field("visited", "閲覧日", "", "", window, cx));
            }
            Task::Reference => {
                title = "参照を入れる".to_owned();
                let mut labels: Vec<String> = Vec::new();
                for path in project.reachable() {
                    if let Some(index) = project.index(&path) {
                        labels.extend(index.labels.iter().map(|label| label.name.clone()));
                    }
                }
                let mut commands = vec!["ref".to_owned()];
                commands.extend(model.profile.active(&model.facts).filter_map(|rule| {
                    match &rule.action {
                        Action::Reference { command, .. } => Some(command.clone()),
                        _ => None,
                    }
                }));
                let commands: Vec<String> = commands.iter().map(|c| format!("\\{c}")).collect();
                fields.push(Field {
                    key: "label",
                    label: "ラベル",
                    control: Control::List(labels, None),
                });
                fields.push(Field {
                    key: "command",
                    label: "書き方",
                    control: Control::Choice(commands, 0),
                });
            }
            Task::Heading => {
                title = "見出しを入れる".to_owned();
                fields.push(Self::field("title", "見出し", "", "", window, cx));
                fields.push(choice("level", "階層", &["1", "2", "3"], 0));
            }
            Task::EditHeading => {
                let Some(at) = heading_at(&index, cursor) else { return };
                title = "見出しを編集".to_owned();
                let heading = &index.headings[at];
                target = Some(heading.span.clone());
                fields.push(Self::field(
                    "title",
                    "見出し",
                    &text[heading.title.clone()],
                    "",
                    window,
                    cx,
                ));
                fields.push(choice("move", "階層", &["変えない", "上げる", "下げる"], 0));
                fields.push(toggle("delete", "見出しを消す", false));
            }
            Task::EditFloat => {
                let Some(at) = self.float_at(&index, cursor, cx) else { return };
                let environment = &index.environments[at];
                let span = environment.span.clone();
                target = Some(span.clone());
                let is_table = project.syntax().tables.contains(&environment.name);
                title =
                    if is_table { "題と置き方".to_owned() } else { "図を編集".to_owned() };
                let inside =
                    |inner: &Range<usize>| span.start <= inner.start && inner.end <= span.end;
                if figure::content(&index, environment) == Content::Image
                    && let Some(image) = index.images.iter().find(|call| inside(&call.span))
                {
                    let (unit, value) = match figure::size(&text, image) {
                        Some(Size::Relative(ratio)) => (0, ratio * 100.),
                        Some(Size::Centimeters(length)) => (1, length),
                        Some(Size::Scale(ratio)) => (2, ratio * 100.),
                        None => (0, 0.),
                    };
                    let value = if value == 0. {
                        String::new()
                    } else {
                        format!("{}", (value * 100.).round() / 100.)
                    };
                    fields.push(choice(
                        "unit",
                        "大きさ",
                        &["幅の割合（%）", "幅（cm）", "倍率（%）"],
                        unit,
                    ));
                    fields.push(Self::field("size", "値", &value, "変えない", window, cx));
                }
                let caption = index.captions.iter().find(|call| call.environment == Some(at));
                if let Some(argument) = caption.and_then(|call| call.required(0)) {
                    fields.push(Self::field(
                        "caption",
                        "題",
                        &text[argument.span.clone()],
                        "",
                        window,
                        cx,
                    ));
                }
                if !index.labels.iter().any(|label| label.environment == Some(at)) {
                    fields.push(Self::field("label", "ラベル", "", "なし", window, cx));
                }
                if caption.is_some() {
                    let (above, below) = figure::spacing(&text, &index, at)
                        .map_or((String::new(), String::new()), |(a, b)| {
                            (a.to_string(), b.to_string())
                        });
                    fields.push(Self::field(
                        "above",
                        "題の上（pt）",
                        &above,
                        "変えない",
                        window,
                        cx,
                    ));
                    fields.push(Self::field(
                        "below",
                        "題の下（pt）",
                        &below,
                        "変えない",
                        window,
                        cx,
                    ));
                }
                if place_names.len() > 1 {
                    let now = current_place(&text, environment);
                    let at = places.iter().position(|(method, _)| *method == now).unwrap_or(0);
                    fields.push(choice("place", "置き方", &place_names, at));
                }
            }
            Task::AddWork => {
                title = "文献を追加".to_owned();
                fields.push(choice("mode", "種類", &Kind::ALL.map(|(_, name)| name), 0));
                // どの種類でも、その種類の項目の順に並ぶ。
                for name in [
                    "著者名",
                    "書名",
                    "論文名",
                    "雑誌名",
                    "巻号",
                    "ページ",
                    "出版社",
                    "発行年",
                    "組織名",
                    "ページ名",
                    "URL",
                    "閲覧日",
                    "内容",
                ] {
                    fields.push(Self::field(name, name, "", "", window, cx));
                }
                fields.push(Self::field("key", "文献の名前", "", "自動", window, cx));
            }
            // 一覧から開く。
            Task::Cite | Task::EditWork => return,
            Task::Punctuation => {
                title = "句読点をそろえる".to_owned();
                let ruled = model.profile.punctuation(&model.facts).and_then(|(style, _)| style);
                let now = model.punctuation();
                if ruled.is_none() {
                    fields.push(choice(
                        "style",
                        "形",
                        &["，．", "、。"],
                        usize::from(now == Some(Punctuation::Kuten)),
                    ));
                }
                if !selected.is_empty() {
                    target = Some(selected);
                    fields.push(choice("range", "範囲", &["選んだ部分", "文書全体"], 0));
                }
            }
        }
        let initial = values(&fields, cx);
        let form = Form { title, task, fields, initial };
        self.open_popup(Body::Form(form), target.map(|span| (file, span)), cx);
    }

    /// 一覧にある文献を直す。
    pub(super) fn work_form(
        &mut self,
        (file, span): (String, Range<usize>),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let project = self.model.read(cx).project.as_ref();
        let found = project.and_then(|project| {
            let (document, index) = (project.document(&file)?, project.index(&file)?);
            let items = bibliography::items(document.text(), &index);
            let item = items.into_iter().find(|item| item.span == span)?;
            let body = bibliography::one_line(&document.text()[item.body.clone()]);
            Some((item.key, body))
        });
        let Some((key, body)) = found else { return };
        let body = match body {
            Ok(body) => body,
            Err(message) => {
                return self.model.update(cx, |model, cx| {
                    model.show(&file, Some(span.start..span.start), cx);
                    model.say(message, cx);
                });
            }
        };
        let fields = vec![
            Self::field("body", "内容", &body, "", window, cx),
            Self::field("key", "文献の名前", &key, "", window, cx),
            Field { key: "delete", label: "消す", control: Control::Switch(false) },
        ];
        let initial = values(&fields, cx);
        let (title, task) = ("文献を編集".to_owned(), Task::EditWork);
        let form = Form { title, task, fields, initial };
        self.open_popup(Body::Form(form), Some((file, span)), cx);
    }

    /// いま入っている項目から作る、文献の本文。
    pub(super) fn work_text(&self, form: &Form, cx: &gpui::App) -> String {
        let kind = Kind::ALL[form.choice("mode").min(3)].0;
        let values: Vec<String> = kind.fields().iter().map(|key| form.text(key, cx)).collect();
        let model = self.model.read(cx);
        works::style_of(model).compose(kind, &values, &url_command(model).0)
    }

    /// 文献を一覧に加える編集。書き込んだファイルと、文献の名前も返す。
    fn add_work(
        &self,
        kind: Kind,
        key: String,
        body: &str,
        cx: &gpui::App,
    ) -> Result<(String, Edit, String), String> {
        let model = self.model.read(cx);
        let project = model.project.as_ref().ok_or("文書がありません")?;
        let known: Vec<String> = works::listed(model).into_iter().map(|work| work.key).collect();
        let key = if key.is_empty() { bibliography::free_key(kind, &known) } else { key };
        if known.contains(&key) {
            return Err("同じ名前の文献があります".into());
        }
        let paths = project.reachable();
        let mut lists = paths
            .iter()
            .filter(|path| project.index(path).is_some_and(|index| bibliography::has_list(&index)));
        let file = lists.next().map(String::as_str).or(project.root());
        let file = file.ok_or("最初に読むファイルを選んでください")?;
        let (document, index) =
            project.document(file).zip(project.index(file)).ok_or("参考文献を読めません")?;
        let edit = bibliography::add(document, &index, &key, body)?;
        Ok((file.to_owned(), edit, key))
    }

    /// カーソルを囲む図か表。
    pub(super) fn float_at(&self, index: &Index, at: usize, cx: &gpui::App) -> Option<usize> {
        let model = self.model.read(cx);
        let syntax = model.project.as_ref()?.syntax();
        index.ancestor(index.environment_at(at), |name| {
            syntax.figures.iter().chain(&syntax.tables).any(|known| known == name)
        })
    }

    pub(super) fn render_form(&self, popup: &Popup, form: &Form, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let mut rows = Vec::new();
        for (number, field) in form.fields.iter().enumerate() {
            if !form.is_shown(field) {
                continue;
            }
            let control =
                match &field.control {
                    Control::Text(input) => input_box(input, &theme, cx).into_any_element(),
                    Control::Choice(options, at) => segments(
                        ("choices", number),
                        &theme,
                        Some(*at),
                        options.iter().enumerate().map(|(choice, name)| {
                            segment(
                                ("choice", number * 100 + choice),
                                name.clone(),
                                choice == *at,
                                &theme,
                            )
                            .on_click(Self::act(
                                popup,
                                cx,
                                move |this, _, cx| {
                                    this.set_field(number, choice, cx);
                                },
                            ))
                        }),
                    )
                    .into_any_element(),
                    Control::Switch(on) => switch(("switch", number), field.label, *on, &theme)
                        .on_click(Self::act(popup, cx, {
                            let next = usize::from(!on);
                            move |this, _, cx| this.set_field(number, next, cx)
                        }))
                        .into_any_element(),
                    Control::List(items, at) => {
                        let hover = theme.ink(0.05);
                        let rows = items.iter().enumerate().map(|(choice, name)| {
                            let on = Some(choice) == *at;
                            div()
                                .id(("item", number * 10_000 + choice))
                                .role(gpui::Role::RadioButton)
                                .aria_label(name.clone())
                                .aria_selected(on)
                                .flex_none()
                                .h(px(30.))
                                .px(px(10.))
                                .rounded(px(8.))
                                .flex()
                                .items_center()
                                .cursor_pointer()
                                .when(on, |d| d.bg(theme.ink(0.08)))
                                .when(!on, |d| d.hover(move |style| style.bg(hover)))
                                .child(div().min_w_0().truncate().child(name.clone()))
                                .on_click(Self::act(popup, cx, move |this, _, cx| {
                                    this.set_field(number, choice, cx);
                                }))
                        });
                        // 最初は8つまで。選んだものは、続きにあっても見えるようにする。
                        let shown = (popup.limit - PAGE + 8).max(at.map_or(0, |at| at + 1));
                        let list = div()
                            .flex()
                            .flex_col()
                            .children(rows.take(shown))
                            .when(items.len() > shown, |d| d.child(self.more(popup, cx)));
                        let pick = matches!(form.task, Task::Figure | Task::Code);
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(list)
                            .when(pick, |d| {
                                d.child(div().px(px(10.)).py(px(4.)).child(
                                    link("pick", "ほかのファイルを選ぶ", &theme).on_click(
                                        Self::act(popup, cx, |this, _, cx| this.pick_file(cx)),
                                    ),
                                ))
                            })
                            .into_any_element()
                    }
                };
            rows.push(
                div()
                    .flex_none()
                    .flex()
                    .items_start()
                    .gap(px(12.))
                    .child(div().flex_none().w(px(92.)).pt(px(6.)).child(field.label))
                    .child(control),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .children(self.form_look(popup, form, cx))
            .child(div().px(px(12.)).flex().flex_col().gap(px(12.)).children(rows))
            .children(self.citations_of(popup, form, cx))
            .child(self.footer(popup).child(
                button("confirm", "変更を確認", false, &theme).on_click(Self::act(
                    popup,
                    cx,
                    |this, _, cx| this.submit(cx),
                )),
            ))
    }

    /// 消そうとしている文献を、引用している場所。
    fn citations_of(&self, popup: &Popup, form: &Form, cx: &mut Context<Self>) -> Option<Div> {
        if form.task != Task::EditWork || form.choice("delete") == 0 {
            return None;
        }
        let (theme, project) = (self.theme, self.model.read(cx).project.as_ref()?);
        let (file, span) = self.target_of(popup, cx)?;
        let items = bibliography::items(project.document(&file)?.text(), &*project.index(&file)?);
        let key = items.into_iter().find(|item| item.span.start == span.start)?.key;
        let mut places = Vec::new();
        for path in project.reachable() {
            let (document, index) = (project.document(&path)?, project.index(&path)?);
            let cited = index.citations.iter().filter(|citation| citation.name == key);
            places.extend(cited.map(|citation| {
                let at = citation.name_span.start;
                (path.clone(), document.line_of(at) + 1, at)
            }));
        }
        if places.is_empty() {
            return None;
        }
        let rows = places.into_iter().take(popup.limit).enumerate();
        let rows: Vec<_> = rows
            .map(|(number, (path, line, at))| {
                let label = format!("{path} の {line} 行目");
                div().child(link(("cited", number), label, &theme).on_click(Self::act(
                    popup,
                    cx,
                    move |this, _, cx| {
                        this.model.update(cx, |model, cx| model.show(&path, Some(at..at), cx));
                    },
                )))
            })
            .collect();
        Some(div().px(px(12.)).child("引用している場所").children(rows))
    }

    fn form(&self) -> Option<&Form> {
        match &self.active()?.body {
            Body::Form(form) => Some(form),
            _ => None,
        }
    }

    fn form_mut(&mut self) -> Option<&mut Form> {
        match &mut self.active_mut()?.body {
            Body::Form(form) => Some(form),
            _ => None,
        }
    }

    /// 隣の入力欄へ移る。
    pub(super) fn next_field(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.form() else { return };
        let inputs = form.inputs(cx);
        if let Some(at) = inputs.iter().position(|focus| focus.is_focused(window)) {
            let next = (at as isize + step).rem_euclid(inputs.len() as isize) as usize;
            window.focus(&inputs[next], cx);
        }
    }

    /// 通し確認用。名前で欄に入れる。
    #[doc(hidden)]
    pub fn fill_field(
        &mut self,
        key: &str,
        value: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let form = self.form_mut().expect("入力欄が出ていない");
        let field = form.fields.iter_mut().find(|field| field.key == key).expect("欄がない");
        match &mut field.control {
            Control::Text(input) => input.update(cx, |input, cx| input.set_text(value, window, cx)),
            Control::Choice(options, at) => {
                *at = options.iter().position(|name| name == value).expect("選択肢がない");
            }
            Control::Switch(on) => *on = value == "on",
            Control::List(items, at) => {
                *at = Some(items.iter().position(|name| name == value).expect("項目がない"));
            }
        }
        cx.notify();
    }

    pub(super) fn set_field(&mut self, number: usize, value: usize, cx: &mut Context<Self>) {
        if let Some(form) = self.form_mut()
            && let Some(field) = form.fields.get_mut(number)
        {
            match &mut field.control {
                Control::Choice(_, at) => *at = value,
                Control::Switch(on) => *on = value == 1,
                Control::List(_, at) => *at = Some(value),
                Control::Text(_) => {}
            }
        }
        if let Some(popup) = self.active_mut() {
            popup.message = None;
        }
        cx.notify();
    }

    /// 文書のフォルダの外のファイルは、中へ写してから使う。
    fn pick_file(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.active().map(|popup| popup.id) else { return };
        let answer = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = answer.await else { return };
            let Some(path) = paths.first().cloned() else { return };
            let _ = this.update(cx, |this, cx| {
                if this.resume(id) {
                    this.add_file(&path, cx);
                }
            });
        })
        .detach();
    }

    /// 落とすか貼り付けた画像を、文書に写して「図を入れる」に出す。
    pub(super) fn add_images(
        &mut self,
        paths: &[PathBuf],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let images: Vec<_> = paths.iter().filter(|path| is_image(path)).collect();
        let refused = if self.model.read(cx).project.is_none() {
            Some("画像を入れる文書を開いてください")
        } else if images.is_empty() {
            Some("ここに入れられるのは画像だけです")
        } else {
            None
        };
        if let Some(message) = refused {
            return self.model.update(cx, |model, cx| model.say(message, cx));
        }
        let is_figure =
            |popup: &Popup| matches!(&popup.body, Body::Form(form) if form.task == Task::Figure);
        // 開いている「図を入れる」があれば、入力した内容を残して画像だけを足す。
        match self.popups.iter_mut().find(|popup| is_figure(popup)) {
            Some(popup) => {
                // 差分を出していれば、入力に戻す。
                popup.proposal = None;
                popup.folded = false;
                self.active = Some(popup.id);
            }
            None => self.new_form(Task::Figure, window, cx),
        }
        if self.active().is_some_and(is_figure) {
            // 最後に加えたものが選ばれるので、先頭の画像を最後にする。
            for path in images.into_iter().rev() {
                self.add_file(path, cx);
            }
        }
    }

    pub fn add_file(&mut self, path: &Path, cx: &mut Context<Self>) {
        let Some(form) = self.form() else { return };
        let name = if form.task == Task::Figure { "figures" } else { "code" };
        let added = self.model.update(cx, |model, cx| {
            let project = model.project.as_mut()?;
            let result = bring(&project.folder, path, &project.beside_root(name));
            match result {
                Ok(added) => {
                    let _ = project.scan();
                    model.check();
                    Some(added)
                }
                Err(error) => {
                    log::error!("ファイルを加えられない: {error}");
                    model.say("ファイルを加えられません", cx);
                    None
                }
            }
        });
        if let (Some(added), Some(form)) = (added, self.form_mut()) {
            for field in &mut form.fields {
                if let ("file", Control::List(items, at)) = (field.key, &mut field.control) {
                    let known = items.iter().position(|item| *item == added);
                    *at = Some(known.unwrap_or_else(|| {
                        items.insert(0, added.clone());
                        0
                    }));
                }
            }
        }
        cx.notify();
    }

    pub fn submit(&mut self, cx: &mut Context<Self>) {
        self.propose(Source::Body, cx);
    }

    pub(super) fn edits_of(
        &self,
        popup: &Popup,
        form: &Form,
        cx: &gpui::App,
    ) -> Result<Edits, String> {
        let model = self.model.read(cx);
        let project = model.project.as_ref().ok_or("文書がありません")?;
        let (file, target) = match &popup.pin {
            Some(_) => self.target_of(popup, cx).ok_or("対象がソースからなくなりました")?,
            None => (model.current.clone(), model.cursor..model.cursor),
        };
        let document = project.document(&file).ok_or("文書がありません")?;
        let index = project.index(&file).ok_or("文書がありません")?;
        let (text, newline) = (document.text(), document.newline());
        let at = target.start;
        let place = |shape| insert::check(document, &index, at, shape);
        let labels: Vec<String> = project
            .files
            .keys()
            .filter_map(|path| project.index(path))
            .flat_map(|index| index.labels.iter().map(|l| l.name.clone()).collect::<Vec<_>>())
            .collect();
        let mut edits: Vec<Edit> = Vec::new();
        let mut packages: Vec<String> = Vec::new();
        let mut elsewhere: Edits = BTreeMap::new();
        let block = |body: String| -> Result<Edit, &'static str> {
            place(Shape::Block)?;
            Ok(insert::block(document, at, &body))
        };
        let caption = form.text("caption", cx);
        outline::check_text(&caption)?;
        match form.task {
            Task::Figure => {
                let file = form.text("file", cx);
                if file.is_empty() {
                    return Err("画像を選んでください".into());
                }
                let width = number(&form.text("width", cx)).filter(|w| (1. ..=100.).contains(w));
                let width = width.ok_or("幅は 1 から 100 で入れてください")?;
                let label = figure::free_label("fig", &file, &labels);
                let above = fixes::caption_above(&model.profile, &model.facts, "figure", false);
                let known = figure::placements(&model.profile, &model.facts);
                let method = PLACES
                    .iter()
                    .filter(|(method, _)| known.contains_key(method))
                    .nth(form.choice("place"))
                    .map_or(Placement::Near, |(method, _)| *method);
                let (option, package) = known.get(&method).cloned().unwrap_or_default();
                packages.push("graphicx".into());
                packages.extend(package);
                let mut body = figure::insert(
                    &project.written(&file),
                    &caption,
                    &label,
                    above,
                    &option,
                    newline,
                )
                .replace("width=0.8\\linewidth", &format!("width={}\\linewidth", width / 100.));
                if method == Placement::Barrier {
                    body += &format!("\\FloatBarrier{newline}");
                }
                edits.push(block(body)?);
            }
            Task::Table => {
                let count = |key| {
                    number(&form.text(key, cx)).map(|n| n as usize).filter(|n| (1..=50).contains(n))
                };
                let (Some(rows), Some(columns)) = (count("rows"), count("columns")) else {
                    return Err("行と列は 1 から 50 で入れてください".into());
                };
                let above = fixes::caption_above(&model.profile, &model.facts, "table", true);
                let label = figure::free_label(
                    "tab",
                    if caption.is_empty() { "table" } else { &caption },
                    &labels,
                );
                let title = format!("  \\caption{{{caption}}}\\label{{{label}}}{newline}");
                let row = format!(
                    "    {} \\\\{newline}    \\hline{newline}",
                    vec![" "; columns].join("&")
                );
                let grid = format!(
                    "  \\begin{{tabular}}{{|{}}}{newline}    \\hline{newline}{}  \\end{{tabular}}{newline}",
                    "c|".repeat(columns),
                    row.repeat(rows)
                );
                let (first, second) = if above { (title, grid) } else { (grid, title) };
                edits.push(block(format!(
                    "\\begin{{table}}[htbp]{newline}  \\centering{newline}{first}{second}\\end{{table}}{newline}"
                ))?);
            }
            Task::Formula => {
                let kind = [Formula::Inline, Formula::Display, Formula::Numbered, Formula::Aligned]
                    [form.choice("mode")];
                let label = form.text("label", cx);
                if labels.contains(&label) {
                    return Err("同じラベルがあります".into());
                }
                if label.contains(['{', '}', '\\', '%', '#', ',']) {
                    return Err("ラベルに使えない文字があります".into());
                }
                let body = outline::formula(kind, &label, newline);
                if kind == Formula::Aligned {
                    packages.push("amsmath".into());
                }
                edits.push(if place(Shape::InMath).is_ok() {
                    // 数式の中では、複数行だけが入れ子にできる。
                    if kind != Formula::Aligned {
                        return Err("数式の中に入れられるのは「複数行」だけです".into());
                    }
                    Edit::insert(at, outline::nested(newline))
                } else if kind == Formula::Inline {
                    place(Shape::Inline)?;
                    Edit::insert(at, body)
                } else {
                    block(body)?
                });
            }
            Task::Code => {
                let path = form.text("file", cx);
                if path.is_empty() {
                    return Err("ファイルを選んでください".into());
                }
                let lines = lines_of(&form.text("lines", cx))?;
                let (backend, outside) = code_rule(&model.profile, &model.facts);
                let language = Language::of(&path);
                let source = std::fs::read(project.folder.join(&path))
                    .map_err(|_| "ファイルを読めません")?;
                let source =
                    String::from_utf8(source).map_err(|_| "UTF-8 のファイルだけ載せられます")?;
                let count = source.lines().count();
                if lines.as_ref().is_some_and(|lines| *lines.end() > count) {
                    return Err(format!("このファイルは {count} 行です"));
                }
                let styled = backend == CodeBackend::Listings && form.choice("style") == 1;
                let style = if styled { code::style_name(language) } else { String::new() };
                let body = if outside && form.choice("copy") == 0 {
                    code::external(backend, &project.written(&path), language, &lines, &style)
                } else {
                    code::copied(backend, &path, language, &lines, &source, newline)?
                };
                let body = if caption.is_empty() {
                    format!("{body}{newline}")
                } else {
                    let above = fixes::caption_above(&model.profile, &model.facts, "figure", false);
                    let label = figure::free_label("fig", &path, &labels);
                    let title = format!("  \\caption{{{caption}}}\\label{{{label}}}{newline}");
                    let (first, second) = if above {
                        (title, format!("  {body}{newline}"))
                    } else {
                        (format!("  {body}{newline}"), title)
                    };
                    format!(
                        "\\begin{{figure}}[htbp]{newline}{first}{second}\\end{{figure}}{newline}"
                    )
                };
                edits.push(block(body)?);
                packages.push(
                    if backend == CodeBackend::Listings { "listings" } else { "minted" }.into(),
                );
                if styled {
                    self.style_edit(
                        form,
                        &file,
                        language,
                        &mut elsewhere,
                        &mut edits,
                        &mut packages,
                        cx,
                    )?;
                }
            }
            Task::EditCode => {
                let call = index
                    .inputs
                    .iter()
                    .find(|call| call.span == target && call.name == "lstinputlisting")
                    .ok_or("このコードの見た目は、ソースで変えてください")?;
                let path = call
                    .required(0)
                    .map(|argument| text[argument.span.clone()].to_owned())
                    .unwrap_or_default();
                let language = Language::of(&path);
                let name = code::style_name(language);
                let option = call.optional();
                let old = option.map_or("", |option| &text[option.span.clone()]);
                let mut parts: Vec<String> = old
                    .split(',')
                    .map(|p| p.trim().to_owned())
                    .filter(|p| !p.is_empty() && !p.starts_with("style="))
                    .collect();
                if form.choice("style") == 1 {
                    parts.push(format!("style={name}"));
                    self.style_edit(
                        form,
                        &file,
                        language,
                        &mut elsewhere,
                        &mut edits,
                        &mut packages,
                        cx,
                    )?;
                }
                let new = parts.join(",");
                if new != old {
                    edits.push(match option {
                        Some(option) => Edit::new(option.span.clone(), new),
                        None => Edit::insert(
                            call.required(0).map_or(call.span.end, |a| a.outer().start),
                            format!("[{new}]"),
                        ),
                    });
                }
            }
            Task::LongTable => {
                let inner = index.environments.iter().position(|environment| {
                    environment.name != "center"
                        && environment.parent.is_some_and(|parent| {
                            index.environments[parent].span.start == target.start
                        })
                });
                let inner = inner.ok_or("この中に表がありません")?;
                let root = project
                    .root()
                    .and_then(|root| Some((project.document(root)?.text(), project.index(root)?)));
                if root.is_some_and(|(text, index)| pages::two_columns(text, &index)) {
                    return Err("二段組の文書では、ページをまたぐ表にできません".into());
                }
                if keeps_tables(model) {
                    return Err("このテンプレートでは、表をページの途中で切れません".into());
                }
                let heads = form.text("heads", cx);
                let options = LongTable {
                    heads: heads.parse().map_err(|_| "見出しの行は、数で入れてください")?,
                    repeat: [Repeat::None, Repeat::Same, Repeat::Continued]
                        [form.choice("repeat").min(2)],
                    rule: form.choice("rule") == 1,
                };
                let syntax = project.syntax();
                let made = pages::long_table(text, &index, syntax, inner, options, newline)?;
                edits.push(made.edit);
                packages.extend(made.packages.into_iter().map(str::to_owned));
            }
            Task::PageCode => {
                let listing = pages::listing_at(text, &index, target.start);
                let listing = listing.ok_or("コードがありません")?;
                let last = last_line(model, &listing).ok_or("コードのファイルを読めません")?;
                let paging = match form.choice("mode") {
                    0 => Paging::Continue { closed: form.choice("closed") == 1 },
                    1 => Paging::Together,
                    _ => Paging::Ranges(
                        form.text("ranges", cx)
                            .split([',', '，', '、'])
                            .filter(|part| !part.trim().is_empty())
                            .map(|part| {
                                lines_of(part.trim())?.ok_or_else(|| "行を入れてください".into())
                            })
                            .collect::<Result<_, String>>()?,
                    ),
                };
                if form.choice("mode") == 0 && page_break(model) == Some(false) {
                    return Err("このテンプレートでは、コードをページの途中で切れません".into());
                }
                let syntax = project.syntax();
                let made = pages::paginate(text, &index, syntax, &listing, last, &paging, newline)?;
                edits.push(made.edit);
                packages.extend(made.packages.into_iter().map(str::to_owned));
            }
            Task::Url => {
                place(Shape::Inline)?;
                let written = form.text("url", cx);
                let end = form.text("end", cx);
                let address = if !end.is_empty() && written.starts_with(&end) {
                    end
                } else {
                    written.clone()
                };
                let address =
                    url::only_url(&address).ok_or("https:// から始まる URL を入れてください")?;
                if url::is_inside(&index, at) {
                    return Err("ここはもう URL のコマンドの中です".into());
                }
                let mode =
                    [Mode::Show, Mode::Link, Mode::Reference, Mode::Plain][form.choice("mode")];
                let (command, package) = url_command(model);
                // URL の後ろにあった句読点は、本文として残す。
                let rest = &written[address.len().min(written.len())..];
                match mode {
                    Mode::Reference => {
                        let values = ["author", "title", "", "visited"];
                        let mut values = values.map(|key| form.text(key, cx));
                        for value in &values {
                            outline::check_text(value)?;
                        }
                        values[2] = address.to_owned();
                        let body = works::style_of(model).compose(Kind::Web, &values, &command);
                        let (list, edit, key) =
                            self.add_work(Kind::Web, form.text("key", cx), &body, cx)?;
                        if list == file {
                            edits.push(edit);
                        } else {
                            elsewhere.entry(list).or_default().push(edit);
                        }
                        let cite = works::cite(model);
                        edits.push(Edit::new(target.clone(), format!("\\{cite}{{{key}}}{rest}")));
                        packages.extend(package);
                    }
                    _ => {
                        let label = form.text("label", cx);
                        outline::check_text(&label)?;
                        let body = url::text_for(mode, address, &label, &command);
                        edits.push(Edit::new(target.clone(), format!("{body}{rest}")));
                        match mode {
                            Mode::Show => packages.extend(package),
                            Mode::Link => packages.push("hyperref".into()),
                            _ => {}
                        }
                    }
                }
            }
            Task::Cite => return Err("文献を選んでください".into()),
            Task::AddWork => {
                let kind = Kind::ALL[form.choice("mode").min(3)].0;
                if kind.fields().iter().all(|key| form.text(key, cx).is_empty()) {
                    return Err("項目を入れてください".into());
                }
                for key in kind.fields().iter().filter(|key| **key != "URL") {
                    outline::check_text(&form.text(key, cx))?;
                }
                let address = form.text("URL", cx);
                if kind == Kind::Web && !address.is_empty() {
                    url::only_url(&address).ok_or("https:// から始まる URL を入れてください")?;
                    packages.extend(url_command(model).1);
                }
                let body = self.work_text(form, cx);
                let (list, edit, _) = self.add_work(kind, form.text("key", cx), &body, cx)?;
                elsewhere.entry(list).or_default().push(edit);
            }
            Task::EditWork => {
                let items = bibliography::items(text, &index);
                let item = items.iter().find(|item| item.span.start == target.start);
                let item = item.ok_or("文献がありません")?;
                if form.choice("delete") == 1 {
                    edits.push(bibliography::remove(text, item));
                } else {
                    let key = form.text("key", cx);
                    if key != item.key {
                        bibliography::check_key(&key)?;
                        if works::listed(model).iter().any(|work| work.key == key) {
                            return Err("同じ名前の文献があります".into());
                        }
                        edits.push(Edit::new(item.key_span.clone(), key.clone()));
                        for path in project.reachable() {
                            let Some(index) = project.index(&path) else { continue };
                            let cited = index.citations.iter().filter(|c| c.name == item.key);
                            let renamed: Vec<Edit> = cited
                                .map(|c| Edit::new(c.name_span.clone(), key.clone()))
                                .collect();
                            if path == file {
                                edits.extend(renamed);
                            } else if !renamed.is_empty() {
                                elsewhere.entry(path).or_default().extend(renamed);
                            }
                        }
                    }
                    edits.extend(bibliography::rewrite(text, item, &form.text("body", cx))?);
                }
            }
            Task::Reference => {
                let label = form.text("label", cx);
                if label.is_empty() {
                    return Err("ラベルを選んでください".into());
                }
                place(Shape::Reference)?;
                let command = form.fields.iter().find_map(|field| match &field.control {
                    Control::Choice(names, at) if field.key == "command" => names.get(*at).cloned(),
                    _ => None,
                });
                edits.push(Edit::insert(at, format!("{}{{{label}}}", command.unwrap_or_default())));
            }
            Task::Heading => {
                let title = form.text("title", cx);
                if title.is_empty() {
                    return Err("見出しを入れてください".into());
                }
                let level = 2 + form.choice("level") as u8;
                let command = outline::command_for(&index, project.syntax(), level)
                    .ok_or("この階層の見出しがありません")?;
                outline::check_text(&title)?;
                edits.push(block(format!("\\{command}{{{title}}}{newline}"))?);
            }
            Task::EditHeading => {
                let heading = index
                    .headings
                    .iter()
                    .position(|h| h.span == target)
                    .ok_or("見出しがありません")?;
                if form.choice("delete") == 1 {
                    edits.push(outline::delete(text, &index, heading));
                } else {
                    let title = form.text("title", cx);
                    if title != text[index.headings[heading].title.clone()].trim() {
                        edits.push(outline::rename(&index, heading, &title)?);
                    }
                    if form.choice("move") > 0 {
                        edits.extend(outline::shift(
                            &index,
                            project.syntax(),
                            heading,
                            form.choice("move") == 2,
                        )?);
                    }
                }
            }
            Task::EditFloat => {
                self.float_edits(form, &target, text, &index, &mut edits, &mut packages, cx)?
            }
            Task::Punctuation => {
                let ruled = model.profile.punctuation(&model.facts).and_then(|(style, _)| style);
                let chosen = [Punctuation::Comma, Punctuation::Kuten][form.choice("style").min(1)];
                let style = ruled.unwrap_or(chosen);
                let fix = model.with_rules(|rules| rules.punctuation(style, false)).flatten();
                let mut all = fix.map(|fix| fix.edits).unwrap_or_default();
                if form.has("range") && form.choice("range") == 0 {
                    all.retain(|path, _| *path == file);
                    for edits in all.values_mut() {
                        edits.retain(|edit| {
                            target.start <= edit.range.start && edit.range.end <= target.end
                        });
                    }
                    all.retain(|_, edits| !edits.is_empty());
                }
                if all.is_empty() {
                    return Err("変えるところはありません".into());
                }
                return Ok(all);
            }
        }
        if edits.is_empty() && elsewhere.is_empty() {
            return Err("変えるところはありません".into());
        }
        if !edits.is_empty() {
            elsewhere.entry(file).or_default().extend(edits);
        }
        packages.sort();
        packages.dedup();
        for package in packages {
            let added = model.with_rules(|rules| rules.add_package(&mut elsewhere, &package));
            if added != Some(true) {
                return Err(format!("最初に読むファイルに {package} を足せません"));
            }
        }
        Ok(elsewhere)
    }

    #[expect(clippy::too_many_arguments, reason = "edits_of の一部を分けたもの")]
    fn float_edits(
        &self,
        form: &Form,
        target: &Range<usize>,
        text: &str,
        index: &Index,
        edits: &mut Vec<Edit>,
        packages: &mut Vec<String>,
        cx: &gpui::App,
    ) -> Result<(), String> {
        let model = self.model.read(cx);
        let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
        let at = index
            .environments
            .iter()
            .position(|e| e.span == *target)
            .ok_or("図か表がありません")?;
        let inside = |span: &Range<usize>| target.start <= span.start && span.end <= target.end;
        if form.has("place") {
            let known = figure::placements(&model.profile, &model.facts);
            let method = PLACES
                .iter()
                .filter(|(method, _)| known.contains_key(method))
                .nth(form.choice("place"))
                .map_or(Placement::Near, |(method, _)| *method);
            if method != current_place(text, &index.environments[at])
                && let Some(choice) = known.get(&method)
            {
                edits.extend(figure::place(text, index, at, method, choice, newline));
                packages.extend(choice.1.clone());
            }
        }
        if form.has("size") && !form.text("size", cx).is_empty() {
            let value = number(&form.text("size", cx)).filter(|value| *value > 0.);
            let value = value.ok_or("大きさは 0 より大きい数で入れてください")?;
            let size = match form.choice("unit") {
                0 => Size::Relative(value / 100.),
                1 => Size::Centimeters(value),
                _ => Size::Scale(value / 100.),
            };
            if let Some(image) = index.images.iter().find(|call| inside(&call.span))
                && figure::size(text, image) != Some(size)
            {
                edits.push(figure::resize(text, image, size, true));
            }
        }
        let caption = index.captions.iter().find(|call| call.environment == Some(at));
        if let Some(argument) = caption.and_then(|call| call.required(0)) {
            let new = form.text("caption", cx);
            if new != text[argument.span.clone()].trim() {
                edits.push(Edit::new(argument.span.clone(), new));
            }
        }
        let label = form.text("label", cx);
        if !label.is_empty() {
            edits.push(outline::add_label(index, at, &label)?);
        }
        let (above, below) = (form.text("above", cx), form.text("below", cx));
        if !above.is_empty() || !below.is_empty() {
            let old = figure::spacing(text, index, at);
            let start = old.unwrap_or((10., 0.));
            let read = |value: &str, default: f32| {
                if value.is_empty() {
                    Some(default)
                } else {
                    number(value).filter(|v| v.abs() <= 100.)
                }
            };
            let (Some(above), Some(below)) = (read(&above, start.0), read(&below, start.1)) else {
                return Err("間隔は -100 から 100 の数で入れてください".into());
            };
            let loaded = model.facts.packages.iter().any(|name| name == "caption");
            if old != Some((above, below)) {
                edits.extend(figure::set_spacing(text, index, at, (above, below), loaded, newline));
            }
        }
        Ok(())
    }

    /// 言語ごとの見た目を、最初に読むファイルに書く。
    #[expect(clippy::too_many_arguments, reason = "edits_of の一部を分けたもの")]
    fn style_edit(
        &self,
        form: &Form,
        file: &str,
        language: Language,
        elsewhere: &mut Edits,
        edits: &mut Vec<Edit>,
        packages: &mut Vec<String>,
        cx: &gpui::App,
    ) -> Result<(), String> {
        let model = self.model.read(cx);
        let project = model.project.as_ref().ok_or("文書がありません")?;
        let root = project.root().ok_or("最初に読むファイルを設定で選んでください")?;
        let (Some(document), Some(index)) = (project.document(root), project.index(root)) else {
            return Err("最初に読むファイルを読めません".into());
        };
        let look = LOOKS[form.choice("look").min(LOOKS.len() - 1)].0;
        let style = Style {
            look,
            numbers: form.choice("numbers") == 1,
            frame: form.choice("frame") == 1,
            size: SIZES[form.choice("size").min(SIZES.len() - 1)].to_owned(),
            ..Style::default()
        };
        let edit = code::set_style(document.text(), &index, language, &style, document.newline())
            .ok_or("最初に読むファイルに本文がありません")?;
        if look == Look::Color {
            packages.push("color".into());
        }
        if root == file {
            edits.push(edit);
        } else {
            elsewhere.entry(root.to_owned()).or_default().push(edit);
        }
        Ok(())
    }
}

/// URL を書く命令と、要るパッケージ。
fn url_command(model: &crate::model::Model) -> (String, Option<String>) {
    let ruled = model.profile.active(&model.facts).find_map(|rule| match &rule.action {
        Action::Url { command, package } => Some((command.clone(), package.clone())),
        _ => None,
    });
    ruled.unwrap_or(("url".to_owned(), Some("url".to_owned())))
}

fn style_fields(fields: &mut Vec<Field>, style: &Style) {
    let names = LOOKS.iter().map(|(_, name)| (*name).to_owned()).collect();
    fields.push(Field { key: "look", label: "色", control: Control::Choice(names, 0) });
    let sizes = ["小", "より小", "最小"].map(str::to_owned).to_vec();
    fields.push(Field { key: "size", label: "文字", control: Control::Choice(sizes, 0) });
    fields.push(Field {
        key: "numbers", label: "行番号", control: Control::Switch(style.numbers)
    });
    fields.push(Field { key: "frame", label: "枠", control: Control::Switch(style.frame) });
}

/// テンプレートが決めたコードの載せ方。
/// コードをページの途中で切ってよいか。テンプレートに書かれていなければ `None`。
fn page_break(model: &crate::model::Model) -> Option<bool> {
    model.profile.active(&model.facts).find_map(|rule| match &rule.action {
        Action::Code { page_break, .. } => *page_break,
        _ => None,
    })
}

/// 表は、ページの途中で切らない決まりか。
fn keeps_tables(model: &crate::model::Model) -> bool {
    let stops = |action: &Action| matches!(action, Action::OnePage { targets } if targets.iter().any(|t| t == "table"));
    model.profile.active(&model.facts).any(|rule| stops(&rule.action))
}

/// 載せているコードの最後の行。
fn last_line(model: &crate::model::Model, listing: &Listing) -> Option<usize> {
    if listing.last.is_some() {
        return listing.last;
    }
    let project = model.project.as_ref()?;
    let base = project.root().and_then(|root| root.rsplit_once('/')).map_or("", |(base, _)| base);
    let path = project.folder.join(base).join(listing.path.as_ref()?);
    let bytes = std::fs::read(path).ok()?;
    Some(String::from_utf8_lossy(&bytes).lines().count()).filter(|count| *count > 0)
}

/// 切ってよいかがわからないときに、確認の画面に添える文。
pub(super) fn page_risk(form: &Form, model: &crate::model::Model) -> String {
    match form.task {
        Task::PageCode if form.choice("mode") == 0 && page_break(model).is_none() => {
            "ページをまたいでよいかは、テンプレートに決まりがありません。確認が必要です".into()
        }
        Task::LongTable => "表の位置は、書いた場所に決まります".into(),
        _ => String::new(),
    }
}

fn code_rule(
    profile: &te_core::rules::Profile,
    facts: &te_core::rules::Facts,
) -> (CodeBackend, bool) {
    profile
        .active(facts)
        .find_map(|rule| match &rule.action {
            Action::Code { backends, external, .. } => {
                Some((*backends.first().unwrap_or(&CodeBackend::Listings), *external))
            }
            _ => None,
        })
        .unwrap_or((CodeBackend::Listings, true))
}

fn current_place(text: &str, environment: &te_core::index::Environment) -> Placement {
    let option = environment.arguments.iter().find(|argument| argument.optional);
    if option.is_some_and(|option| text[option.span.clone()].contains('H')) {
        Placement::Fixed
    } else if text[environment.span.end..].trim_start().starts_with("\\FloatBarrier") {
        Placement::Barrier
    } else {
        Placement::Near
    }
}

/// その位置が属する見出し。
pub(super) fn heading_at(index: &Index, at: usize) -> Option<usize> {
    index.headings.iter().rposition(|heading| heading.span.start <= at)
}

pub(super) fn lines_of(text: &str) -> Result<Option<RangeInclusive<usize>>, String> {
    if text.is_empty() {
        return Ok(None);
    }
    let (from, to) = text.split_once('-').unwrap_or((text, text));
    match (from.trim().parse::<usize>(), to.trim().parse::<usize>()) {
        (Ok(from), Ok(to)) if 1 <= from && from <= to => Ok(Some(from..=to)),
        _ => Err("行は「3-20」のように入れてください".into()),
    }
}

/// ファイルを文書のフォルダへ写す。同じ名前があれば、番号を付ける。
fn bring(folder: &std::path::Path, path: &std::path::Path, name: &str) -> std::io::Result<String> {
    let path = te_core::project::plain(&path.canonicalize()?);
    let folder = te_core::project::plain(&folder.canonicalize()?);
    if let Ok(inside) = path.strip_prefix(&folder) {
        return Ok(te_core::project::slashes(inside));
    }
    let bytes = std::fs::read(&path)?;
    let file = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let (stem, extension) = file.rsplit_once('.').unwrap_or((&file, ""));
    std::fs::create_dir_all(folder.join(name))?;
    for number in 1.. {
        let candidate = match number {
            1 => format!("{name}/{file}"),
            _ => format!("{name}/{stem}-{number}.{extension}"),
        };
        let target = folder.join(&candidate);
        if !target.exists() {
            te_core::project::write_whole(&target, &bytes)?;
            return Ok(candidate);
        }
        if std::fs::read(&target)? == bytes {
            return Ok(candidate);
        }
    }
    unreachable!("空いている番号が必ずある")
}
