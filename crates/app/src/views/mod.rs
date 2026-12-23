//! 窓の中身。左に構成、中央にソース、右に PDF。

use std::path::PathBuf;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Bounds, Context, Div, Entity, FocusHandle, Focusable, FontWeight, KeyBinding,
    MouseButton, PathPromptOptions, Role, SharedString, Subscription, TitlebarOptions, Window,
    WindowBounds, WindowControlArea, WindowOptions, actions, div, point, prelude::*, px, size,
};
use te_core::diagnostics::Diagnostic;
use te_core::rules::Severity;

use crate::editor::Editor;
use crate::glass::surface;
use crate::model::{Event, Model};
use crate::preview::Preview;
use crate::theme::{Theme, alpha};
use crate::widgets::{button, capsule, glyph, icon, link, tip};

actions!(texeditor, [Build, Save, Open, ZoomIn, ZoomOut, ZoomReset, Cancel]);

const NAME: &str = "RustTexEditor";
const EDGE: f32 = 12.;
const SIDEBAR: f32 = 224.;
const HEADER: f32 = 64.;
const ROW: f32 = 34.;

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("f5", Build, None),
        KeyBinding::new("ctrl-s", Save, None),
        KeyBinding::new("ctrl-o", Open, None),
        KeyBinding::new("ctrl-=", ZoomIn, None),
        KeyBinding::new("ctrl--", ZoomOut, None),
        KeyBinding::new("ctrl-0", ZoomReset, None),
        KeyBinding::new("escape", Cancel, None),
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

/// 右側に出すもの。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    Pdf,
    Problems,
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
    focus: FocusHandle,
    theme: Theme,
    side: Side,
    menu: Option<Vec<MenuItem>>,
    /// 長い一覧を、どこまで出すか。
    limit: usize,
    _model: [Subscription; 2],
}

impl Root {
    fn new(model: Entity<Model>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let editor = cx.new(|cx| Editor::new(model.clone(), window, cx));
        let preview = cx.new(|cx| Preview::new(model.clone(), cx));
        window.focus(&editor.focus_handle(cx), cx);
        let changes = cx.observe(&model, |_, _, cx| cx.notify());
        let events = cx.subscribe_in(&model, window, |this, model, event, window, cx| {
            if matches!(event, Event::Opened) {
                this.side = Side::Pdf;
                this.limit = 30;
                let name = model.read(cx).name();
                window.set_window_title(&format!("{name} - {NAME}"));
            }
        });
        let leaving = model.clone();
        window.on_window_should_close(cx, move |window, cx| {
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
        Self {
            theme: Theme::current(&model.read(cx).settings, window.appearance()),
            model,
            editor,
            preview,
            focus: cx.focus_handle(),
            side: Side::Pdf,
            menu: None,
            limit: 30,
            _model: [changes, events],
        }
    }

    fn choose(&mut self, folder: bool, cx: &mut Context<Self>) {
        self.menu = None;
        let answer = cx.prompt_for_paths(PathPromptOptions {
            files: !folder,
            directories: folder,
            multiple: false,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = answer.await else { return };
            let Some(path) = paths.first().cloned() else { return };
            let _ = this.update(cx, |this, cx| this.open_path(path, cx));
        })
        .detach();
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
        let entries = self.outline(cx);
        let list = div()
            .id("outline")
            .flex_1()
            .min_h_0()
            .mt(px(8.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(2.))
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
                    .when(self.model.read(cx).project.is_some(), |d| d.child(title).child(list)),
            )
    }

    /// 見出しの木。読み込む順に、すべてのファイルの見出しを並べる。
    fn outline(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = self.theme;
        let model = self.model.read(cx);
        let Some(project) = &model.project else { return Vec::new() };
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
        entries
            .into_iter()
            .enumerate()
            .map(|(number, (path, at, level, title))| {
                let (on, hover) = (current == Some(number), theme.ink(0.05));
                div()
                    .id(("heading", number))
                    .role(Role::Button)
                    .aria_label(title.clone())
                    .aria_selected(on)
                    .flex_none()
                    .h(px(ROW))
                    .pl(px(12. + 16. * f32::from(level - top)))
                    .pr(px(12.))
                    .rounded(px(10.))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .when(on, |d| d.bg(theme.ink(0.08)))
                    .when(!on, |d| d.hover(move |style| style.bg(hover)))
                    .child(div().min_w_0().truncate().child(title))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.model.update(cx, |model, cx| model.show(&path, Some(at..at), cx));
                        window.focus(&this.editor.focus_handle(cx), cx);
                    }))
                    .into_any_element()
            })
            .collect()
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
            label: "ファイルを開く".into(),
            checked: false,
            apart: true,
            run: Rc::new(|this, _, cx| this.choose(false, cx)),
        });
        items.push(MenuItem {
            label: "フォルダを開く".into(),
            checked: false,
            apart: false,
            run: Rc::new(|this, _, cx| this.choose(true, cx)),
        });
        self.menu = Some(items);
    }

    fn render_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = self.theme;
        let items = self.menu.as_ref()?;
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
                        .left(px(EDGE + 10.))
                        .top(px(EDGE + 54.))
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
                        ),
                )
                .into_any_element(),
        )
    }

    // ---- 上 ----

    fn header(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let model = self.model.read(cx);
        let (building, ready) = (model.is_building(), model.project.is_some());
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
        let label = if building { "中止" } else { "PDFを作成" };
        div()
            .absolute()
            .top_0()
            .left(px(EDGE + SIDEBAR))
            .right_0()
            .h(px(HEADER))
            .pt(px(EDGE))
            .pr(px(EDGE))
            .flex()
            .items_start()
            .gap(px(10.))
            .child(div().flex_1().h_full().window_control_area(WindowControlArea::Drag))
            .when(ready, |d| {
                d.child(
                    button("build", label, !building, &theme)
                        .h(px(40.))
                        // 文字が変わっても、幅を変えない。
                        .w(px(112.))
                        .rounded_full()
                        .tooltip(tip(if building { "作成中" } else { "F5" }, theme))
                        .on_click(cx.listener(|this, _, _, cx| this.build(cx))),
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

    fn build(&mut self, cx: &mut Context<Self>) {
        self.model.update(cx, |model, cx| {
            if model.is_building() {
                model.stop();
                cx.notify();
            } else {
                model.build(cx);
            }
        });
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
                shell().child(div().flex_1().min_w_0().child(notice.clone())).into_any_element(),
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
        let many = problems.len() > 1 && self.side != Side::Problems;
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
                        .child(problem.message.clone())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.jump(&target, cx);
                            window.focus(&this.editor.focus_handle(cx), cx);
                        })),
                )
                .when(many, |d| {
                    d.child(link("problems", "すべての問題", &theme).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.side = Side::Problems;
                            cx.notify();
                        },
                    )))
                })
                .into_any_element(),
        )
    }

    // ---- 右 ----

    fn problems(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let model = self.model.read(cx);
        let problems = model.problems();
        let more = problems.len() > self.limit;
        let rows: Vec<_> = problems
            .into_iter()
            .take(self.limit)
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
                    .when(problem.line.is_some(), |d| {
                        d.cursor_pointer().hover(move |style| style.bg(hover))
                    })
                    .child(icon(glyph::WARNING, 14.).mt(px(3.)).text_color(color))
                    .child(
                        div().flex_1().min_w_0().child(problem.message.clone()).when(
                            !place.is_empty(),
                            |d| {
                                d.child(div().text_color(theme.sub).text_size(px(12.)).child(place))
                            },
                        ),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.jump(&target, cx)))
            })
            .collect();
        self.panel("問題", cx).child(
            div()
                .id("list")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .children(rows)
                .when(more, |d| {
                    d.child(div().p(px(12.)).child(link("more", "さらに表示", &theme).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.limit += 30;
                            cx.notify();
                        }),
                    )))
                }),
        )
    }

    /// 右側に出す面。見出しと、PDF に戻る操作を持つ。
    fn panel(&self, title: &'static str, cx: &mut Context<Self>) -> Div {
        div()
            .size_full()
            .p(px(14.))
            .rounded(px(14.))
            .bg(self.theme.card)
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(link("back", "PDFに戻る", &self.theme).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.side = Side::Pdf;
                            cx.notify();
                        },
                    ))),
            )
    }

    fn right(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        match self.side {
            Side::Problems => self.problems(cx).into_any_element(),
            Side::Pdf => {
                let model = self.model.read(cx);
                if model.built.is_none() {
                    // 紙の置き場所だけを示す。
                    return div()
                        .size_full()
                        .rounded(px(14.))
                        .bg(theme.ink(0.03))
                        .into_any_element();
                }
                div()
                    .relative()
                    .size_full()
                    .child(self.preview.clone())
                    .when(model.is_stale() && !model.is_building(), |d| {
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
                                        .child("変更前の PDF です"),
                                ),
                        )
                    })
                    .into_any_element()
            }
        }
    }

    /// 何も開いていないとき。
    fn welcome(&self, cx: &mut Context<Self>) -> Div {
        div().size_full().flex().items_center().justify_center().child(
            div()
                .flex()
                .gap(px(10.))
                .child(
                    button("open-file", "ファイルを開く", true, &self.theme)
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
                        .child(div().flex_1().min_h_0().child(self.editor.clone()))
                        .children(self.bar(cx)),
                )
                .child(div().flex_1().min_w_0().h_full().child(self.right(cx)))
        } else {
            self.welcome(cx)
        };
        div()
            .id("root")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &Build, _, cx| {
                this.model.update(cx, |model, cx| model.build(cx));
            }))
            .on_action(cx.listener(|this, _: &Save, _, cx| {
                this.model.update(cx, |model, cx| {
                    if model.save(cx) && model.settings.build_on_save {
                        model.build(cx);
                    }
                });
            }))
            .on_action(cx.listener(|this, _: &Open, _, cx| this.choose(false, cx)))
            .on_action(cx.listener(|this, _: &ZoomIn, _, cx| {
                this.preview.update(cx, |preview, cx| preview.zoom(Some(1.25), cx));
            }))
            .on_action(cx.listener(|this, _: &ZoomOut, _, cx| {
                this.preview.update(cx, |preview, cx| preview.zoom(Some(0.8), cx));
            }))
            .on_action(cx.listener(|this, _: &ZoomReset, _, cx| {
                this.preview.update(cx, |preview, cx| preview.zoom(None, cx));
            }))
            .on_action(cx.listener(|this, _: &Cancel, _, cx| {
                if this.menu.take().is_none() {
                    this.side = Side::Pdf;
                }
                cx.notify();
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
                    .left(px(EDGE + SIDEBAR + EDGE))
                    .right(px(EDGE))
                    .top(px(HEADER))
                    .bottom(px(EDGE))
                    .child(content),
            )
            .child(self.header(window, cx))
            .child(self.sidebar(cx))
            .children(self.render_menu(cx))
    }
}
