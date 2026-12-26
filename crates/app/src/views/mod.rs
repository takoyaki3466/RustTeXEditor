//! 窓の中身。左に構成、中央にソース、右に PDF。

mod changes;
mod compare;
pub(crate) mod complete;
mod create;
mod diagrams;
mod export;
mod find;
mod flow;
mod form;
mod formula;
mod grid;
mod looks;
mod options;
mod popup;
mod templates;
mod versions;
mod works;

use std::collections::BTreeSet;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;

use gpui::{
    AnimationExt as _, AnyElement, App, Bounds, Context, Div, Entity, ExternalPaths, FocusHandle,
    Focusable, FontWeight, KeyBinding, MouseButton, MouseDownEvent, Pixels, Point, Role,
    ScrollHandle, SharedString, Subscription, TitlebarOptions, Window, WindowBounds,
    WindowControlArea, WindowOptions, actions, div, point, prelude::*, px, size,
};
use te_core::diagnostics::Diagnostic;
use te_core::rules::Severity;
use te_core::template::Package;

pub use changes::Proposal;
pub use form::Task;
pub use grid::Grid;
pub use templates::Detail;

use popup::{Body, Popup};

use crate::editor::{Editor, PastedImages, PastedUrl};
use crate::glass::surface;
use crate::input::{self, TextInput};
use crate::model::{Event, Model};
use crate::preview::Preview;
use crate::progress::{Place, Progress};
use crate::theme::{Theme, alpha};
use crate::widgets::{button, capsule, drawing, glyph, icon, link, motion, source, tip};

actions!(
    texeditor,
    [
        Proceed,
        Build,
        Save,
        Open,
        Find,
        Replace,
        FindNext,
        FindPrevious,
        FindList,
        FindInPdf,
        ZoomIn,
        ZoomOut,
        ZoomReset,
        Cancel,
        Export,
        New
    ]
);

const NAME: &str = "RustTexEditor";
const EDGE: f32 = 12.;
const SIDEBAR: f32 = 157.;
/// 挿入バーの幅。
const BAR: f32 = 64.;
const HEADER: f32 = 64.;
const ROW: f32 = 34.;
/// 長い一覧を、一度に出す数。
const PAGE: usize = 30;

pub fn bind_keys(cx: &mut App) {
    formula::bind_keys(cx);
    flow::bind_keys(cx);
    cx.bind_keys([
        KeyBinding::new("f5", Build, None),
        KeyBinding::new("ctrl-shift-e", Export, None),
        KeyBinding::new("ctrl-s", Save, None),
        KeyBinding::new("ctrl-o", Open, None),
        KeyBinding::new("ctrl-n", New, None),
        KeyBinding::new("ctrl-f", Find, None),
        KeyBinding::new("ctrl-r", Replace, None),
        KeyBinding::new("ctrl-h", Replace, None),
        KeyBinding::new("f3", FindNext, None),
        KeyBinding::new("shift-f3", FindPrevious, None),
        KeyBinding::new("shift-enter", FindPrevious, Some(find::CONTEXT)),
        KeyBinding::new("ctrl-shift-f", FindList, None),
        KeyBinding::new("ctrl-alt-j", FindInPdf, None),
        KeyBinding::new("ctrl-=", ZoomIn, None),
        KeyBinding::new("ctrl--", ZoomOut, None),
        KeyBinding::new("ctrl-0", ZoomReset, None),
        KeyBinding::new("escape", Cancel, None),
        KeyBinding::new("ctrl-enter", Proceed, None),
        KeyBinding::new("enter", input::Enter, Some(create::CONTEXT)),
    ]);
}

pub fn open(model: Entity<Model>, cx: &mut App) {
    let default = Bounds::centered(None, size(px(1280.), px(800.)), cx);
    let bounds = model.read(cx).settings.window.map_or(default, |(x, y, width, height)| {
        let bounds = Bounds::new(point(px(x), px(y)), size(px(width), px(height)));
        // 外した画面の位置を覚えていたら、見える所に戻す。
        let visible = cx
            .displays()
            .iter()
            .any(|display| display.bounds().contains(&(bounds.origin + point(px(80.), px(20.)))));
        if visible { bounds } else { Bounds { size: bounds.size, ..default } }
    });
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some(NAME.into()),
            appears_transparent: true,
            traffic_light_position: None,
        }),
        window_min_size: Some(size(px(820.), px(480.))),
        ..Default::default()
    };
    let opening = cx.open_window(options, |window, cx| cx.new(|cx| Root::new(model, window, cx)));
    cx.spawn(async move |_| {
        if let Err(error) = opening.await {
            log::error!("窓を開けない: {error}");
        }
    })
    .detach();
}

/// 画面で編集する対象。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Form(Task),
    Table,
    Refresh,
}

type Handler = Rc<dyn Fn(&mut Root, &mut Window, &mut Context<Root>)>;

struct MenuItem {
    label: SharedString,
    checked: bool,
    /// 前の項目と離す。
    apart: bool,
    run: Handler,
}

pub struct Root {
    model: Entity<Model>,
    editor: Entity<Editor>,
    preview: Entity<Preview>,
    progress: Entity<Progress>,
    focus: FocusHandle,
    theme: Theme,
    /// PDF の上に積むもの。先頭が一番上。
    popups: Vec<Popup>,
    /// 操作中のもの。
    active: Option<usize>,
    /// 入力した内容があるまま、最後に閉じたもの。
    closed: Option<Popup>,
    serial: usize,
    column: ScrollHandle,
    /// 最後に描いたときの、ポップアップの大きさ。
    sizes: popup::Sizes,
    diagrams: diagrams::Loaded,
    /// 閉じている途中のもの。
    leaving: Vec<popup::Leaving>,
    menu: Option<(Point<Pixels>, Vec<MenuItem>)>,
    /// 「PDFを出力」の画面。
    export: Option<export::Dialog>,
    /// 「新しい文書」の画面。
    create: Option<create::Dialog>,
    /// ソースの上端の、検索と置換。
    finder: find::Finder,
    query: Entity<TextInput>,
    kind: usize,
    /// 起動したときに戻す画面。
    view: String,
    packages: Vec<Package>,
    /// 継承元が、承認の後に変わったもの。
    outdated: BTreeSet<String>,
    /// 貼り付けたばかりの URL。
    pasted: Option<Range<usize>>,
    sliding: bool,
    /// 次に描くとき、入力をここへ移す。前の入力欄が消えても、キー操作が届くように。
    refocus: Option<FocusHandle>,
    _model: [Subscription; 6],
}

impl Root {
    fn new(model: Entity<Model>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let editor = cx.new(|cx| Editor::new(model.clone(), window, cx));
        let preview = cx.new(|cx| Preview::new(model.clone(), cx));
        let progress = cx.new(|cx| Progress::new(model.clone(), cx));
        // 何も開いていなければエディタを描かないので、キー操作は窓全体で受ける。
        let focus = cx.focus_handle();
        let ready = model.read(cx).project.is_some();
        window.focus(&if ready { editor.focus_handle(cx) } else { focus.clone() }, cx);
        if let Some(report) = std::env::var_os("TE_STARTUP_REPORT") {
            // 1つ目の呼び出しは描く直前なので、その次で描き終わったと見なす。
            window.on_next_frame(move |window, _| {
                window.on_next_frame(move |_, _| _ = std::fs::write(report, "1"));
            });
        }
        let settings = &model.read(cx).settings;
        let (view, model_kind) = (settings.view.clone(), changes::known_kind(settings.kind));
        let query = cx.new(|cx| TextInput::new("", cx));
        let typed = cx.observe(&query, |_, _, cx| cx.notify());
        let pasted = cx.subscribe(&editor, |this, _, PastedUrl(span), cx| {
            let model = this.model.read(cx);
            let index = model.project.as_ref().and_then(|p| p.index(&model.current));
            // もう URL のコマンドの中なら、包み直さない。
            if index.is_some_and(|index| !te_core::url::is_inside(&index, span.start)) {
                this.pasted = Some(span.clone());
                cx.notify();
            }
        });
        let images =
            cx.subscribe_in(&editor, window, |this, _, PastedImages(paths), window, cx| {
                this.add_images(paths, window, cx);
            });
        let changes = cx.observe_in(&model, window, |this, model, window, cx| {
            // 貼り付けた文字が変わったら、もう勧めない。
            let model = model.read(cx);
            let text =
                model.project.as_ref().and_then(|p| p.document(&model.current)).map(|d| d.text());
            if this.pasted.as_ref().is_some_and(|span| {
                text.and_then(|t| t.get(span.clone())).and_then(te_core::url::only_url).is_none()
            }) {
                this.pasted = None;
            }
            this.follow(window, cx);
            this.follow_find(cx);
            cx.notify();
        });
        let events = cx.subscribe_in(&model, window, |this, model, event, window, cx| {
            if let Event::Exported(result) = event {
                this.exported(result, cx);
            }
            if matches!(event, Event::PdfChanged) {
                this.start_compare(cx);
            }
            if matches!(event, Event::Opened) {
                for popup in &mut this.popups {
                    if let Body::Compare(compare) = &mut popup.body {
                        compare.release(cx);
                    }
                }
                this.export = None;
                this.create = None;
                this.refocus = Some(this.editor.focus_handle(cx));
                let undecided =
                    model.read(cx).project.as_ref().is_some_and(|p| !p.undecided.is_empty());
                this.popups.clear();
                this.finder.forget();
                this.closed = None;
                this.active = None;
                this.pasted = None;
                // 前に閉じたときの画面は、起動して最初に開いた文書にだけ戻す。
                let view = std::mem::take(&mut this.view);
                if undecided {
                    this.open_popup(Body::Encodings, None, cx);
                } else {
                    this.reopen_screens(&view, cx);
                }
                let name = model.read(cx).name();
                window.set_window_title(&format!("{name} - {NAME}"));
            }
        });
        // ほかのアプリで直して戻ったとき、すぐに見えるようにする。
        let activation = cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.model.update(cx, |model, cx| model.look(cx));
            }
        });
        let leaving = model.clone();
        let root = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            let _ = root.update(cx, |this, cx| this.remember_view(cx));
            // 保存できないうちは閉じない（知らせを出す）。
            leaving.update(cx, |model, cx| {
                if model.project.is_some() && !model.save(cx) {
                    return false;
                }
                let bounds = window.window_bounds().get_bounds();
                model.leave(Some((
                    bounds.origin.x.as_f32(),
                    bounds.origin.y.as_f32(),
                    bounds.size.width.as_f32(),
                    bounds.size.height.as_f32(),
                )));
                true
            })
        });
        let name = model.read(cx).name();
        if !name.is_empty() {
            window.set_window_title(&format!("{name} - {NAME}"));
        }
        let finder = find::Finder::new(window, cx);
        Self {
            theme: Theme::current(&model.read(cx).settings, window.appearance()),
            model,
            editor,
            preview,
            progress,
            focus,
            popups: Vec::new(),
            active: None,
            closed: None,
            serial: 0,
            column: ScrollHandle::new(),
            sizes: Rc::default(),
            diagrams: Default::default(),
            leaving: Vec::new(),
            menu: None,
            export: None,
            create: None,
            finder,
            query,
            kind: model_kind,
            view,
            packages: Vec::new(),
            outdated: BTreeSet::new(),
            pasted: None,
            sliding: false,
            refocus: None,
            _model: [changes, events, typed, pasted, images, activation],
        }
    }

    fn choose(&mut self, folder: bool, cx: &mut Context<Self>) {
        self.menu = None;
        self.pick(folder, cx, |this, path, cx| this.open_path(path, cx));
    }

    pub fn remember_view(&self, cx: &mut Context<Self>) {
        let (view, kind) = (self.kept_screens(), self.kind);
        self.model.update(cx, |model, _| {
            model.settings.view = view;
            model.settings.kind = kind;
        });
    }

    fn open_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.model.update(cx, |model, cx| {
            if model.project.is_none() || model.save(cx) {
                model.open(&path, cx);
            }
        });
    }

    fn jump(&mut self, problem: &Diagnostic, cx: &mut Context<Self>) {
        let Some(file) = problem.file.clone() else { return };
        let (line, span) = (problem.line, problem.span.clone());
        self.model.update(cx, |model, cx| {
            let start = line.and_then(|line| {
                let document = model.project.as_ref()?.document(&file)?;
                (line < document.line_count()).then(|| document.line_range(line).start)
            });
            // 行がずれていれば、行の先頭へ移る。
            let at = match (start, span) {
                (Some(start), Some(span)) if span.start >= start => Some(span.start..span.start),
                (Some(start), _) => Some(start..start),
                _ => None,
            };
            if at.is_some() {
                model.show(&file, at, cx);
            }
        });
    }

    // ---- 左 ----

    fn sidebar(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let model = self.model.read(cx);
        let name = model.name();
        let hover = theme.ink(0.05);
        let title = div()
            .id("document")
            .role(Role::Button)
            .aria_label("文書")
            .h(px(40.))
            .px(px(12.))
            .rounded(px(10.))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .cursor_pointer()
            .hover(move |style| style.bg(hover))
            .font_weight(FontWeight::SEMIBOLD)
            .text_size(px(14.))
            .child(div().min_w_0().truncate().child(name))
            .child(icon(glyph::DOWN, 10.).text_color(theme.sub))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_menu(cx)));
        let (entries, current) = self.outline(cx);
        let ink = theme.ink(0.08);
        // いまの節の下地。別の節へ移ると、滑って付いてくる。
        let mark = current.map(|current| {
            div().absolute().left_0().right_0().h(px(ROW)).rounded(px(10.)).bg(ink).with_spring(
                "mark",
                motion::spring(current as f32).with_epsilon(0.002),
                |d, at| d.top(px(at * (ROW + 2.))),
            )
        });
        let list = div()
            .id("outline")
            .flex_1()
            .min_h_0()
            .mt(px(8.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .relative()
            .gap(px(2.))
            .children(mark)
            .children(entries);
        div()
            .absolute()
            .left(px(EDGE))
            .top(px(EDGE))
            .bottom(px(EDGE))
            .w(px(SIDEBAR))
            .rounded(px(18.))
            .child(surface(&theme, true, 18.))
            .child(
                div()
                    .relative()
                    .size_full()
                    .flex()
                    .flex_col()
                    .p(px(10.))
                    .when(self.model.read(cx).project.is_some(), |d| d.child(title).child(list))
                    .when(self.model.read(cx).project.is_none(), |d| d.child(div().flex_1()))
                    .child(self.shelf(cx)),
            )
    }

    /// 左の下端。文書がなくても使える。
    fn shelf(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let entry = |id: &'static str, picture, on: bool| {
            let hover = theme.ink(0.05);
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(id)
                .h(px(ROW))
                .px(px(12.))
                .rounded(px(10.))
                .flex()
                .items_center()
                .gap(px(10.))
                .cursor_pointer()
                .when(on, |d| d.bg(theme.ink(0.08)))
                .when(!on, |d| d.hover(move |style| style.bg(hover)))
                .child(drawing(picture, 17., theme.sub))
                .child(id)
        };
        div()
            .flex_none()
            .pt(px(8.))
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(
                entry(
                    "テンプレート",
                    drawing::TEMPLATE,
                    self.is_open(|body| matches!(body, Body::Templates | Body::Template(_))),
                )
                .on_click(cx.listener(|this, _, _, cx| this.show_templates(cx))),
            )
            .child(
                entry(
                    "設定",
                    drawing::SETTINGS,
                    self.is_open(|body| matches!(body, Body::Options)),
                )
                .on_click(cx.listener(|this, _, _, cx| this.show_options(cx))),
            )
    }

    /// 見出しの木。読み込む順に、すべてのファイルの見出しを並べる。
    /// いまの節の番号も返す。
    fn outline(&self, cx: &mut Context<Self>) -> (Vec<AnyElement>, Option<usize>) {
        let theme = self.theme;
        let model = self.model.read(cx);
        let Some(project) = &model.project else { return (Vec::new(), None) };
        let mut paths = project.reachable();
        if !paths.contains(&model.current) {
            paths = vec![model.current.clone()];
        }
        let mut entries = Vec::new();
        for path in &paths {
            let (Some(index), Some(document)) = (project.index(path), project.document(path))
            else {
                continue;
            };
            for heading in &index.headings {
                // 索引は少し遅れて作り直すので、範囲が本文に収まるものだけを使う。
                let Some(title) = document.text().get(heading.title.clone()) else { continue };
                let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
                entries.push((path.clone(), heading.span.start, heading.level, title));
            }
        }
        let top = entries.iter().map(|(_, _, level, _)| *level).min().unwrap_or(0);
        let current = entries
            .iter()
            .rposition(|(path, at, ..)| *path == model.current && *at <= model.cursor);
        let entries = entries
            .into_iter()
            .enumerate()
            .map(|(number, (path, at, level, title))| {
                let (on, hover) = (current == Some(number), theme.ink(0.05));
                let indent = 12. * f32::from(level - top);
                div()
                    .id(("heading", number))
                    .role(Role::Button)
                    .aria_label(title.clone())
                    .aria_selected(on)
                    .flex_none()
                    .h(px(ROW))
                    .pl(px(10. + indent))
                    .pr(px(8.))
                    .rounded(px(10.))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .when(!on, |d| d.hover(move |style| style.bg(hover)))
                    // 入りきらない見出しだけ、全文を吹き出しに出す。
                    .when(columns(&title) as f32 * 6.8 > SIDEBAR - 48. - indent, |d| {
                        d.tooltip(tip(title.clone(), theme))
                    })
                    .child(div().min_w_0().truncate().child(title))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.model.update(cx, |model, cx| model.show(&path, Some(at..at), cx));
                        window.focus(&this.editor.focus_handle(cx), cx);
                    }))
                    .into_any_element()
            })
            .collect();
        (entries, current)
    }

    fn toggle_menu(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        if self.menu.take().is_some() {
            return;
        }
        let model = self.model.read(cx);
        let mut items = Vec::new();
        if let Some(project) = &model.project {
            for path in project.files.keys() {
                let target = path.clone();
                items.push(MenuItem {
                    label: path.clone().into(),
                    checked: *path == model.current,
                    apart: false,
                    run: Rc::new(move |this, _, cx| {
                        this.model.update(cx, |model, cx| model.show(&target, None, cx));
                    }),
                });
            }
        }
        items.push(MenuItem {
            label: "新しい文書".into(),
            checked: false,
            apart: true,
            run: Rc::new(|this, window, cx| this.show_create(None, window, cx)),
        });
        items.push(MenuItem {
            label: "ファイルを開く".into(),
            checked: false,
            apart: false,
            run: Rc::new(|this, _, cx| this.choose(false, cx)),
        });
        items.push(MenuItem {
            label: "フォルダを開く".into(),
            checked: false,
            apart: false,
            run: Rc::new(|this, _, cx| this.choose(true, cx)),
        });
        self.menu = Some((point(px(EDGE + 10.), px(EDGE + 54.)), items));
    }

    /// ソースの左の、入れるものの並び。
    fn insert_bar(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        // 低い窓では詰めて、すべて見えるようにする。
        let height = if window.viewport_size().height < px(520.) { 40. } else { 46. };
        let theme = self.theme;
        let hover = theme.ink(0.07);
        let items = Task::INSERT.into_iter().map(|(task, name, picture)| {
            div()
                .id(name)
                .role(Role::Button)
                .aria_label(format!("{name}を入れる"))
                .relative()
                .h(px(height))
                .rounded(px(12.))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(3.))
                .cursor_pointer()
                .hover(move |style| style.bg(hover))
                .active(|style| style.opacity(0.6))
                .child(drawing(picture, 20., theme.text))
                .child(
                    div()
                        .text_size(px(10.5))
                        .line_height(px(13.))
                        .text_color(theme.sub)
                        .child(name),
                )
                .on_click(cx.listener(move |this, _, window, cx| this.new_form(task, window, cx)))
        });
        div()
            .absolute()
            .left(px(EDGE * 2. + SIDEBAR))
            .top(px(HEADER))
            .w(px(BAR))
            .p(px(6.))
            .rounded(px(18.))
            .flex()
            .flex_col()
            .child(surface(&theme, false, 18.))
            .children(items)
    }

    /// ソースを右ボタンで押したとき。その場所でできることを先に出す。
    fn source_menu(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        let mut items = Vec::new();
        for (name, target) in self.targets(cx) {
            items.push(MenuItem {
                label: name.into(),
                checked: false,
                apart: false,
                run: Rc::new(move |this, window, cx| this.edit_target(target, window, cx)),
            });
        }
        if self.model.read(cx).built.is_some() {
            items.push(MenuItem {
                label: "PDF で見る".into(),
                checked: false,
                apart: false,
                run: Rc::new(|this, _, cx| this.find_in_pdf(cx)),
            });
        }
        items.push(MenuItem {
            label: "句読点をそろえる".into(),
            checked: false,
            apart: false,
            run: Rc::new(|this, window, cx| this.new_form(Task::Punctuation, window, cx)),
        });
        self.menu = Some((at, items));
        cx.notify();
    }

    /// PDF を右ボタンで押したとき。
    fn pdf_menu(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        let live = self.model.read(cx).settings.live;
        let mut items = vec![
            MenuItem {
                label: "入力に合わせて更新".into(),
                checked: live,
                apart: false,
                run: Rc::new(move |this, _, cx| {
                    this.model.update(cx, |model, cx| model.set_live(!live, cx));
                }),
            },
            MenuItem {
                label: "いま更新".into(),
                checked: false,
                apart: false,
                run: Rc::new(|this, _, cx| this.model.update(cx, |model, cx| model.build(cx))),
            },
        ];
        if !self.bases(cx).is_empty() {
            items.push(MenuItem {
                label: "前の PDF と比べる".into(),
                checked: false,
                apart: true,
                run: Rc::new(|this, _, cx| this.show_compare(cx)),
            });
        }
        self.menu = Some((at, items));
        cx.notify();
    }

    /// カーソルの所にあり、画面で編集できるもの。
    fn targets(&self, cx: &App) -> Vec<(&'static str, Target)> {
        let model = self.model.read(cx);
        let Some(index) = model.project.as_ref().and_then(|p| p.index(&model.current)) else {
            return Vec::new();
        };
        let at = model.cursor;
        let mut found = Vec::new();
        let code = index.inputs.iter().any(|call| {
            call.name == "lstinputlisting" && call.span.start <= at && at <= call.span.end
        });
        if code {
            found.push(("コードの見た目", Target::Form(Task::EditCode)));
        }
        if let Some(document) = model.project.as_ref().and_then(|p| p.document(&model.current))
            && te_core::pages::listing_at(document.text(), &index, at).is_some()
        {
            found.push(("コードのページ分け", Target::Form(Task::PageCode)));
        }
        if self.copied_at(cx).is_some() {
            found.push(("コードを写し直す", Target::Refresh));
        }
        let flow = model.project.as_ref().and_then(|p| p.document(&model.current));
        if flow.is_some_and(|d| te_core::chart::at(d.text(), &index, at).is_some()) {
            found.push(("フローを編集", Target::Form(Task::Flow)));
        }
        if grid::table_at(&index, at).is_some() {
            found.push(("表を編集", Target::Table));
            if index.ancestor(index.environment_at(at), |name| name == "table").is_some() {
                found.push(("ページをまたぐ表にする", Target::Form(Task::LongTable)));
            }
        } else if index.math.iter().any(|math| math.span.start < at && at < math.span.end) {
            found.push(("数式を編集", Target::Form(Task::Formula)));
        } else if self.float_at(&index, at, cx).is_some() {
            found.push(("図を編集", Target::Form(Task::EditFloat)));
        }
        let heading = index.headings.iter().any(|h| h.span.start <= at && at <= h.span.end);
        if heading {
            found.push(("見出しを編集", Target::Form(Task::EditHeading)));
        }
        found
    }

    pub fn edit_target(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        match target {
            Target::Form(task) => self.new_form(task, window, cx),
            Target::Table => self.edit_table(window, cx),
            Target::Refresh => self.refresh_code(cx),
        }
    }

    /// カーソルの所にある、本文へ写したコード。
    fn copied_at(&self, cx: &App) -> Option<te_core::code::Copied> {
        let model = self.model.read(cx);
        let project = model.project.as_ref()?;
        let (document, index) = (project.document(&model.current)?, project.index(&model.current)?);
        let line = document.line_of(model.cursor.min(document.text().len()));
        te_core::code::copies(document.text(), &index).into_iter().find(|copied| {
            let first = document.line_of(copied.body.start).saturating_sub(2);
            (first..=document.line_of(copied.body.end) + 1).contains(&line)
        })
    }

    /// 元のファイルから、コードを写し直す。
    pub fn refresh_code(&mut self, cx: &mut Context<Self>) {
        let Some(copied) = self.copied_at(cx) else { return };
        let target = (self.model.read(cx).current.clone(), copied.body);
        // 変えるところがなければ、理由だけを知らせる。
        if let Some(message) = self.propose_alone(changes::Source::Refresh, Some(target), cx) {
            self.model.update(cx, |model, cx| model.say(message, cx));
        }
    }

    fn refresh_edits(&self, popup: &Popup, cx: &App) -> Result<form::Edits, String> {
        let (file, span) = self.target_of(popup, cx).ok_or("対象がソースからなくなりました")?;
        let project = self.model.read(cx).project.as_ref().ok_or("文書がありません")?;
        let document = project.document(&file).ok_or("文書がありません")?;
        let index = project.index(&file).ok_or("文書がありません")?;
        let copies = te_core::code::copies(document.text(), &index);
        let copied = copies.into_iter().find(|copied| copied.body == span);
        let copied = copied.ok_or("対象がソースからなくなりました")?;
        let source = te_core::project::join("", &copied.path)
            .and_then(|path| std::fs::read_to_string(project.folder.join(path)).ok())
            .ok_or("元のファイルを読めません")?;
        let edit = te_core::code::refresh(document.text(), &copied, &source, document.newline())?;
        let edit = edit.ok_or("元のファイルと同じです")?;
        Ok(form::Edits::from([(file, vec![edit])]))
    }

    fn find_in_pdf(&mut self, cx: &mut Context<Self>) {
        self.model.update(cx, |model, cx| model.find_in_pdf(cx));
        cx.notify();
    }

    fn render_menu(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = self.theme;
        let (at, items) = self.menu.as_ref()?;
        // 窓の外にはみ出さない所に出す。
        let room = window.viewport_size();
        let height = px((items.len() as f32 * 32. + 24.).min(420.));
        let left = at.x.min(room.width - px(260. + EDGE)).max(px(EDGE));
        let top = at.y.min(room.height - height - px(EDGE)).max(px(EDGE));
        let rows = items.iter().enumerate().map(|(number, item)| {
            let hover = theme.ink(0.07);
            let run = item.run.clone();
            div()
                .id(("menu", number))
                .role(Role::MenuItem)
                .aria_label(item.label.clone())
                .h(px(32.))
                .px(px(10.))
                .when(item.apart, |d| d.mt(px(10.)))
                .rounded(px(8.))
                .flex()
                .items_center()
                .gap(px(8.))
                .cursor_pointer()
                .hover(move |style| style.bg(hover))
                .child(
                    div()
                        .w(px(14.))
                        .flex_none()
                        .when(item.checked, |d| d.child(icon(glyph::CHECK, 11.))),
                )
                .child(div().min_w_0().truncate().child(item.label.clone()))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.menu = None;
                    run(this, window, cx);
                    cx.notify();
                }))
        });
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.menu = None;
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .absolute()
                        .left(left)
                        .top(top)
                        .w(px(260.))
                        .max_h(px(420.))
                        .rounded(px(14.))
                        .occlude()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(surface(&theme, true, 14.))
                        .child(
                            div()
                                .id("menu")
                                .role(Role::Menu)
                                .relative()
                                .max_h(px(420.))
                                .overflow_y_scroll()
                                .p(px(6.))
                                .flex()
                                .flex_col()
                                .children(rows),
                        )
                        .with_animation("menu-in", motion::ease(200), move |d, part| {
                            d.opacity(part).top(top - px(6. * (1. - part)))
                        }),
                )
                .into_any_element(),
        )
    }

    // ---- 上 ----

    fn header(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let model = self.model.read(cx);
        let ready = model.project.is_some();
        let caption = |id: &'static str, glyph, area, hover: gpui::Hsla| {
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(id)
                .window_control_area(area)
                .relative()
                .w(px(40.))
                .h_full()
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .hover(move |style| style.bg(hover))
                .child(icon(glyph, 10.))
        };
        let restore = if window.is_maximized() { glyph::RESTORE } else { glyph::MAXIMIZE };
        div()
            .absolute()
            .top_0()
            .left(px(EDGE * 3. + SIDEBAR + BAR))
            .right_0()
            .h(px(HEADER))
            .pt(px(EDGE))
            .pr(px(EDGE))
            .flex()
            .items_start()
            .gap(px(10.))
            .when(ready, |d| d.child(self.tools(cx)))
            .child(div().flex_1().h_full().window_control_area(WindowControlArea::Drag))
            .when(ready, |d| {
                d.child(
                    // 出力の画面を出している間は、そちらのボタンだけを目立たせる。
                    button("open-export", "PDFを出力", self.export.is_none(), &theme)
                        .h(px(40.))
                        .w(px(112.))
                        .rounded_full()
                        .tooltip(tip("Ctrl+Shift+E", theme))
                        .on_click(cx.listener(|this, _, window, cx| this.show_export(window, cx))),
                )
            })
            .child(
                capsule(&theme)
                    .child(caption(
                        "最小化",
                        glyph::MINIMIZE,
                        WindowControlArea::Min,
                        theme.ink(0.07),
                    ))
                    .child(caption("最大化", restore, WindowControlArea::Max, theme.ink(0.07)))
                    .child(caption(
                        "閉じる",
                        glyph::CLOSE,
                        WindowControlArea::Close,
                        alpha(theme.danger, 0.75),
                    )),
            )
    }

    /// ソースの上に置く操作。
    fn tools(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let hover = theme.ink(0.07);
        let tool = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(label)
                .relative()
                .h_full()
                .px(px(16.))
                .rounded_full()
                .flex()
                .items_center()
                .gap(px(8.))
                .cursor_pointer()
                .hover(move |style| style.bg(hover))
                .when(id == "find", |d| d.child(drawing(drawing::SEARCH, 16., theme.sub)))
                .child(label)
        };
        let first = self.targets(cx).into_iter().next();
        capsule(&theme)
            .child(
                tool("find", "検索")
                    .tooltip(tip("Ctrl+Shift+F", theme))
                    .on_click(cx.listener(|this, _, window, cx| this.find(window, cx))),
            )
            .children(first.map(|(label, target)| {
                tool("edit", label).on_click(
                    cx.listener(move |this, _, window, cx| this.edit_target(target, window, cx)),
                )
            }))
    }

    // ---- 中央の下 ----

    /// 問題を1つだけ出す。カーソルの行にあればそれ、なければ最も重いもの。
    fn bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = self.theme;
        let model = self.model.read(cx);
        let shell = || {
            div()
                .flex_none()
                .min_h(px(44.))
                .px(px(16.))
                .py(px(8.))
                .rounded(px(12.))
                .bg(theme.card)
                .flex()
                .items_center()
                .gap(px(12.))
        };
        if let Some(notice) = &model.notice {
            return Some(
                shell()
                    .child(div().flex_1().min_w_0().child(source(notice.clone())))
                    .when(model.can_revert, |d| {
                        d.child(link("revert", "変更を取り消す", &theme).on_click(cx.listener(
                            |this, _, _, cx| this.model.update(cx, |model, cx| model.revert(cx)),
                        )))
                    })
                    .child(link("dismiss", "閉じる", &theme).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.model.update(cx, |model, cx| {
                                model.notice = None;
                                model.can_revert = false;
                                cx.notify();
                            });
                        },
                    )))
                    .into_any_element(),
            );
        }
        if let Some(title) = self.closed_title() {
            return Some(
                shell()
                    .child(div().flex_1().min_w_0().child(format!("「{title}」を閉じました")))
                    .child(
                        link("reopen", "元に戻す", &theme)
                            .on_click(cx.listener(|this, _, _, cx| this.reopen_closed(cx))),
                    )
                    .child(link("dismiss", "閉じる", &theme).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.forget_closed(cx);
                            cx.notify();
                        },
                    )))
                    .into_any_element(),
            );
        }
        if self.pasted.is_some() {
            return Some(
                shell()
                    .child(div().flex_1().min_w_0().child("URL を貼り付けました"))
                    .child(link("url", "書き方を選ぶ", &theme).on_click(
                        cx.listener(|this, _, window, cx| this.new_form(Task::Url, window, cx)),
                    ))
                    .into_any_element(),
            );
        }
        let problems = model.problems();
        let line = model
            .project
            .as_ref()
            .and_then(|project| project.document(&model.current))
            .map(|document| document.line_of(model.cursor.min(document.text().len())));
        let here = problems.iter().find(|problem| {
            problem.file.as_ref() == Some(&model.current)
                && problem.line.is_some()
                && problem.line == line
        });
        let problem = here.or(problems.first())?.clone();
        let many = problems.len() > 1 && !self.is_open(|body| matches!(body, Body::Problems));
        let shown = |body: &Body| {
            matches!(body, Body::Problem(open)
                if (&open.rule, &open.message) == (&problem.rule, &problem.message))
        };
        let fixable = !self.is_open(shown) && !model.fixes(&problem).is_empty();
        let detail = problem.clone();
        let color = if problem.severity == Severity::Error { theme.danger } else { theme.warning };
        let target = problem.clone();
        Some(
            shell()
                .child(icon(glyph::WARNING, 14.).text_color(color))
                .child(
                    div()
                        .id("problem")
                        .role(Role::Button)
                        .aria_label(problem.message.clone())
                        .flex_1()
                        .min_w_0()
                        .when(problem.line.is_some(), |d| {
                            d.cursor_pointer().hover(|style| style.underline())
                        })
                        .child(source(problem.message.clone()))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.jump(&target, cx);
                            window.focus(&this.editor.focus_handle(cx), cx);
                        })),
                )
                .when(fixable, |d| {
                    d.child(link("fix", "直し方", &theme).on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.jump(&detail, cx);
                            this.open_popup(Body::Problem(detail.clone()), None, cx);
                        },
                    )))
                })
                .when(many, |d| {
                    d.child(link("problems", "すべての問題", &theme).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.show_problems(cx);
                        },
                    )))
                })
                .into_any_element(),
        )
    }

    // ---- 右 ----

    fn render_problems(&self, popup: &Popup, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let model = self.model.read(cx);
        let problems = model.problems();
        let more = problems.len() > popup.limit;
        let none = problems.is_empty();
        let rows: Vec<_> = problems
            .into_iter()
            .take(popup.limit)
            .enumerate()
            .map(|(number, problem)| {
                let hover = theme.ink(0.05);
                let color =
                    if problem.severity == Severity::Error { theme.danger } else { theme.warning };
                let place = match (&problem.file, problem.line) {
                    (Some(file), Some(line)) => format!("{file} の {} 行目", line + 1),
                    (Some(file), None) => file.clone(),
                    _ => String::new(),
                };
                let target = problem.clone();
                div()
                    .id(("row", number))
                    .role(Role::Button)
                    .aria_label(problem.message.clone())
                    .px(px(12.))
                    .py(px(9.))
                    .rounded(px(10.))
                    .flex()
                    .items_start()
                    .gap(px(12.))
                    .cursor_pointer()
                    .hover(move |style| style.bg(hover))
                    .child(icon(glyph::WARNING, 14.).mt(px(3.)).text_color(color))
                    .child(
                        div().flex_1().min_w_0().child(source(problem.message.clone())).when(
                            !place.is_empty(),
                            |d| {
                                d.child(div().text_color(theme.sub).text_size(px(12.)).child(place))
                            },
                        ),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.jump(&target, cx);
                        this.open_popup(Body::Problem(target.clone()), None, cx);
                    }))
            })
            .collect();
        let logged = !self.model.read(cx).log.is_empty();
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .when(none, |d| d.child(div().px(px(12.)).pb(px(8.)).child("問題はありません")))
            .when(logged, |d| {
                d.child(div().px(px(12.)).child(link("log", "TeX の記録を見る", &theme).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.open_popup(Body::Log(None), None, cx);
                    }),
                )))
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .children(rows)
                    .when(more, |d| d.child(self.more(popup, cx))),
            )
    }

    fn right(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let model = self.model.read(cx);
        div()
            .relative()
            .size_full()
            .map(|d| match model.built {
                Some(_) => d.child(self.preview.clone()),
                // 紙の置き場所だけを示す。
                None => d.child(div().size_full().rounded(px(14.)).bg(theme.ink(0.03))),
            })
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    this.pdf_menu(event.position, cx);
                }),
            )
            .when(self.progress.read(cx).place(cx) != Place::Dialog, |d| {
                d.child(self.progress.clone())
            })
            .when_some(model.pdf_notice(), |d, notice| {
                d.child(
                    div()
                        .absolute()
                        .bottom(px(14.))
                        .left_0()
                        .right_0()
                        .flex()
                        .justify_center()
                        .child(
                            div()
                                .px(px(14.))
                                .py(px(6.))
                                .rounded(px(10.))
                                .bg(theme.card)
                                .shadow_md()
                                .child(notice),
                        )
                        .with_animation(notice, motion::ease(260), |d, part| d.opacity(part)),
                )
            })
            .into_any_element()
    }

    /// 何も開いていないとき。
    fn welcome(&self, cx: &mut Context<Self>) -> Div {
        div().size_full().flex().items_center().justify_center().child(
            div()
                .flex()
                .gap(px(10.))
                .child(button("new", "新しい文書", true, &self.theme).on_click(
                    cx.listener(|this, _, window, cx| this.show_create(None, window, cx)),
                ))
                .child(
                    button("open-file", "ファイルを開く", false, &self.theme)
                        .on_click(cx.listener(|this, _, _, cx| this.choose(false, cx))),
                )
                .child(
                    button("open-folder", "フォルダを開く", false, &self.theme)
                        .on_click(cx.listener(|this, _, _, cx| this.choose(true, cx))),
                ),
        )
    }
}

impl Focusable for Root {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Root {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.theme = Theme::current(&self.model.read(cx).settings, window.appearance());
        let theme = self.theme;
        let ready = self.model.read(cx).project.is_some();
        if let Some(focus) = self.refocus.take() {
            // 描いていないエディタに移すと、キー操作が届かなくなる。
            let hidden = !ready && focus == self.editor.focus_handle(cx);
            window.focus(if hidden { &self.focus } else { &focus }, cx);
        }
        let content = if ready {
            div()
                .size_full()
                .flex()
                .gap(px(16.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .flex()
                        .flex_col()
                        .gap(px(12.))
                        .children(self.render_find(cx))
                        .child(
                            div()
                                .flex_1()
                                .min_h_0()
                                .child(self.editor.clone())
                                .on_mouse_down(
                                    MouseButton::Right,
                                    cx.listener(|this, event: &MouseDownEvent, _, cx| {
                                        this.source_menu(event.position, cx);
                                    }),
                                )
                                .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                                    let at = window.mouse_position();
                                    this.editor.update(cx, |editor, cx| {
                                        editor.go_to_point(at, window, cx)
                                    });
                                    this.add_images(paths.paths(), window, cx);
                                })),
                        )
                        .children(self.bar(cx)),
                )
                .child(div().flex_1().min_w_0().h_full().child(self.right(cx)))
        } else {
            div()
                .size_full()
                .flex()
                .flex_col()
                .child(div().flex_1().min_h_0().child(self.welcome(cx)))
                .children(self.bar(cx))
        };
        let left = if ready { EDGE * 3. + SIDEBAR + BAR } else { EDGE * 2. + SIDEBAR };
        div()
            .id("root")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &Build, _, cx| {
                this.model.update(cx, |model, cx| model.build(cx));
            }))
            .on_action(cx.listener(|this, _: &Save, _, cx| {
                this.model.update(cx, |model, cx| {
                    model.save(cx);
                });
            }))
            .on_action(cx.listener(|this, _: &Export, window, cx| this.show_export(window, cx)))
            .on_action(cx.listener(|this, _: &Open, _, cx| this.choose(false, cx)))
            .on_action(cx.listener(|this, _: &New, window, cx| this.show_create(None, window, cx)))
            .on_action(cx.listener(|this, _: &Find, window, cx| this.show_find(false, window, cx)))
            .on_action(
                cx.listener(|this, _: &Replace, window, cx| this.show_find(true, window, cx)),
            )
            .on_action(cx.listener(|this, _: &FindNext, _, cx| this.next_match(true, cx)))
            .on_action(cx.listener(|this, _: &FindPrevious, _, cx| this.next_match(false, cx)))
            .on_action(cx.listener(|this, _: &FindList, window, cx| {
                if this.model.read(cx).project.is_some() {
                    this.find(window, cx);
                }
            }))
            // 入力欄を離れずに、確認へ進み、加える。
            .on_action(cx.listener(|this, _: &Proceed, _, cx| match this.screen() {
                _ if this.create.is_some() || this.export.is_some() => {}
                "changes" => this.accept(cx),
                "formula" => this.confirm_formula(cx),
                "flow" => this.confirm_flow(cx),
                "form" => this.submit(cx),
                _ => {}
            }))
            .on_action(cx.listener(|this, _: &input::Enter, window, cx| match this.screen() {
                _ if this.create.is_some() => this.run_create(cx),
                _ if this.export.is_some() => this.enter_export(cx),
                "form" => this.submit(cx),
                "grid" => this.next_cell(1, 0, window, cx),
                _ => {}
            }))
            .on_action(cx.listener(|this, _: &input::Next, window, cx| match this.screen() {
                _ if this.create.is_some() => {}
                "grid" => this.next_cell(0, 1, window, cx),
                _ => this.next_field(1, window, cx),
            }))
            .on_action(cx.listener(|this, _: &input::Previous, window, cx| match this.screen() {
                _ if this.create.is_some() => {}
                "grid" => this.next_cell(0, -1, window, cx),
                _ => this.next_field(-1, window, cx),
            }))
            .on_action(cx.listener(|this, _: &FindInPdf, _, cx| this.find_in_pdf(cx)))
            .on_action(cx.listener(|this, _: &ZoomIn, _, cx| {
                this.preview.update(cx, |preview, cx| preview.zoom(Some(1.25), cx));
            }))
            .on_action(cx.listener(|this, _: &ZoomOut, _, cx| {
                this.preview.update(cx, |preview, cx| preview.zoom(Some(0.8), cx));
            }))
            .on_action(cx.listener(|this, _: &ZoomReset, _, cx| {
                this.preview.update(cx, |preview, cx| preview.zoom(None, cx));
            }))
            .on_action(cx.listener(|this, _: &Cancel, window, cx| {
                if this.menu.take().is_some() {
                } else if this.create.is_some() {
                    this.close_create(cx);
                } else if this.export.is_some() {
                    this.close_export(cx);
                } else if this.finder.open && this.popups.is_empty() {
                    this.close_find(window, cx);
                } else {
                    this.go_back(cx);
                }
                cx.notify();
            }))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.add_images(paths.paths(), window, cx);
            }))
            .relative()
            .size_full()
            .bg(theme.base)
            .text_color(theme.text)
            .text_size(px(13.5))
            .font_family("Yu Gothic UI")
            .child(
                div()
                    .absolute()
                    .left(px(left))
                    .right(px(EDGE))
                    .top(px(HEADER))
                    .bottom(px(EDGE))
                    .child(content),
            )
            .child(self.header(window, cx))
            .child(self.sidebar(cx))
            .when(ready, |d| d.child(self.insert_bar(window, cx)))
            .children(self.render_popups(window.viewport_size(), cx))
            .children(self.render_menu(window, cx))
            .children(self.render_export(cx))
            .children(self.render_create(cx))
    }
}

/// 通し確認から、画面の状態を見て操作するためのもの。
#[doc(hidden)]
impl Root {
    pub fn show_problems(&mut self, cx: &mut Context<Self>) {
        self.open_popup(Body::Problems, None, cx);
    }

    pub fn show_problem(&mut self, rule: &str, cx: &mut Context<Self>) -> bool {
        let found = self.model.read(cx).problems().into_iter().find(|p| p.rule == rule);
        let Some(problem) = found else { return false };
        self.jump(&problem, cx);
        self.open_popup(Body::Problem(problem), None, cx);
        true
    }

    pub fn show_log(&mut self, line: Option<usize>, cx: &mut Context<Self>) {
        self.open_popup(Body::Log(line), None, cx);
    }

    pub fn show_options(&mut self, cx: &mut Context<Self>) {
        self.open_popup(Body::Options, None, cx);
    }

    pub fn show_form(&mut self, task: Task, window: &mut Window, cx: &mut Context<Self>) {
        self.new_form(task, window, cx);
    }

    pub fn show_menu(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        self.source_menu(at, cx);
    }

    pub fn has_pasted_url(&self) -> bool {
        self.pasted.is_some()
    }
}

/// 半角を1、全角を2とした長さ。
fn columns(text: &str) -> usize {
    text.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum()
}
