//! 通し確認。実際の窓を開き、画面の操作を順に行って、ソースと PDF を確かめる。
//!
//! 文書と設定は一時フォルダに置く。TeX がなければ、PDF に関わる所だけを飛ばす。
//! 環境変数 `TE_SHOTS` にフォルダを指定すると、各画面の画像を残す（Python が必要）。

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use gpui::{
    AnyWindowHandle, AppContext, AsyncApp, ClipboardItem, Entity, FileDropEvent, Keystroke,
    PlatformInput, WindowHandle,
};
use te_core::document::Edit;
use te_core::engine::Toolchain;
use te_core::table::Change;
use tex_editor::model::Model;
use tex_editor::settings::{Paths, ThemeMode};
use tex_editor::views::{self, Root, Task};

struct Driver {
    root: WindowHandle<Root>,
    model: Entity<Model>,
}

async fn pause(cx: &AsyncApp, milliseconds: u64) {
    cx.background_executor().timer(Duration::from_millis(milliseconds)).await;
}

/// 条件が成り立つまで待つ。時間切れなら、何を待っていたかを示して失敗する。
async fn until(
    what: &str,
    seconds: u64,
    cx: &mut AsyncApp,
    mut done: impl FnMut(&mut AsyncApp) -> bool,
) {
    let start = Instant::now();
    while !done(cx) {
        assert!(start.elapsed() < Duration::from_secs(seconds), "時間切れ：{what}");
        pause(cx, 20).await;
    }
}

impl Driver {
    fn with<R>(
        &self,
        cx: &mut AsyncApp,
        work: impl FnOnce(&mut Root, &mut gpui::Window, &mut gpui::Context<Root>) -> R,
    ) -> R {
        self.root.update(cx, work).expect("窓がない")
    }

    fn model<R>(
        &self,
        cx: &mut AsyncApp,
        work: impl FnOnce(&mut Model, &mut gpui::Context<Model>) -> R,
    ) -> R {
        self.model.update(cx, work)
    }

    fn key(&self, key: &'static str, cx: &mut AsyncApp) {
        let window: AnyWindowHandle = self.root.into();
        let stroke = Keystroke::parse(key).unwrap();
        window.update(cx, |_, window, cx| window.dispatch_keystroke(stroke, cx)).unwrap();
    }

    /// エクスプローラーから、窓の `x` の所へファイルを落とす。
    async fn drop_files(&self, files: Vec<PathBuf>, x: f32, cx: &mut AsyncApp) {
        let position = gpui::point(gpui::px(x), gpui::px(220.));
        let paths = gpui::ExternalPaths(files.into());
        for event in [
            FileDropEvent::Entered { position, paths },
            FileDropEvent::Pending { position },
            FileDropEvent::Submit { position },
        ] {
            let window: AnyWindowHandle = self.root.into();
            let event = PlatformInput::FileDrop(event);
            window.update(cx, |_, window, cx| window.dispatch_event(event, cx)).unwrap();
            pause(cx, 100).await;
        }
        pause(cx, 300).await;
    }

    fn screen(&self, cx: &mut AsyncApp) -> &'static str {
        self.with(cx, |root, _, _| root.screen())
    }

    fn text(&self, file: &str, cx: &mut AsyncApp) -> String {
        self.model(cx, |model, _| {
            model.project.as_ref().unwrap().document(file).unwrap().text().to_owned()
        })
    }

    /// 本文の中の、その文字のある所へカーソルを移す。
    fn go(&self, needle: &str, cx: &mut AsyncApp) {
        let text = self.text("report.tex", cx);
        let at = text.find(needle).unwrap_or_else(|| panic!("本文にない：{needle}"));
        self.model(cx, |model, cx| model.show("report.tex", Some(at..at), cx));
    }

    async fn form(&self, task: Task, fields: &[(&str, &str)], shot: &str, cx: &mut AsyncApp) {
        pause(cx, 60).await;
        self.with(cx, |root, window, cx| {
            root.show_form(task, window, cx);
            for (key, value) in fields {
                root.fill_field(key, value, window, cx);
            }
        });
        self.shot(shot, cx).await;
        self.with(cx, |root, _, cx| {
            root.submit(cx);
            assert_eq!(root.message(), None, "{task:?}");
            assert_eq!(root.screen(), "changes", "{task:?}");
        });
    }

    fn accept(&self, cx: &mut AsyncApp) {
        self.with(cx, |root, _, cx| {
            let count = root.screens().len();
            root.accept(cx);
            assert_eq!(root.screens().len() + 1, count, "変更が加わらない：{:?}", root.message());
        });
    }

    async fn shot(&self, name: &str, cx: &mut AsyncApp) {
        let Some(folder) = std::env::var_os("TE_SHOTS").map(PathBuf::from) else { return };
        if name.is_empty() {
            return;
        }
        pause(cx, 300).await;
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../../scripts/capture.py");
        let mut command = Command::new("python");
        command.args([script, &std::process::id().to_string()]);
        command.arg(folder.join(format!("{name}.png"))).stdout(Stdio::null());
        let status = cx.background_spawn(async move { command.status() }).await;
        assert!(status.is_ok_and(|status| status.success()), "画像を保存できない：{name}");
    }

    async fn build(&self, cx: &mut AsyncApp) {
        self.key("f5", cx);
        until("PDF の作成が始まる", 5, cx, |cx| {
            self.model(cx, |model, _| model.is_building())
        })
        .await;
        until("PDF の作成が終わる", 120, cx, |cx| {
            self.model(cx, |model, _| !model.is_building())
        })
        .await;
        let (built, stale) = self.model(cx, |model, _| (model.built.is_some(), model.is_stale()));
        let problems = self.model(cx, |model, _| model.problems());
        assert!(built && !stale, "PDF ができない：{problems:?}");
    }
}

async fn scenario(driver: &Driver, folder: &Path, tex: bool, cx: &mut AsyncApp) {
    pause(cx, 400).await;
    driver.shot("01-start", cx).await;
    let root = folder.join("文書/main.tex");
    driver.model(cx, |model, cx| model.open(&root, cx));
    until("文書が開く", 10, cx, |cx| driver.model(cx, |model, _| model.project.is_some())).await;
    // 前に閉じたときの画面に戻る。
    assert_eq!(driver.screen(cx), "search");
    driver.with(cx, |root, _, cx| root.remember_view(cx));
    assert_eq!(
        driver.model(cx, |model, _| (model.settings.view.clone(), model.settings.kind)),
        ("search".into(), 2)
    );
    driver.key("escape", cx);
    driver.model(cx, |model, cx| model.show("report.tex", Some(0..0), cx));
    if tex {
        driver.build(cx).await;
    }
    pause(cx, 600).await;
    driver.shot("02-main", cx).await;

    // 入力して、取り消す。
    let before = driver.text("report.tex", cx);
    driver.go("画像を分類する", cx);
    pause(cx, 60).await;
    driver.key("a", cx);
    assert_eq!(driver.text("report.tex", cx), before.replacen("画像を", "a画像を", 1));
    driver.key("ctrl-z", cx);
    assert_eq!(driver.text("report.tex", cx), before);

    // 問題の一覧、詳しい説明、直し方。
    driver.with(cx, |root, _, cx| root.show_problems(cx));
    driver.shot("03-problems", cx).await;
    assert!(
        driver.with(cx, |root, _, cx| root.show_problem("overfull-table", cx)),
        "はみ出す表を見つけない"
    );
    driver.shot("04-problem", cx).await;
    driver.key("escape", cx);
    assert_eq!(driver.screen(cx), "problems", "前の画面に戻らない");
    driver.key("escape", cx);
    assert_eq!(driver.screen(cx), "pdf");

    // メニュー。
    driver.go("\\begin{tabular}{lrr}", cx);
    pause(cx, 60).await;
    driver.with(cx, |root, _, cx| root.show_menu(gpui::point(gpui::px(500.), gpui::px(400.)), cx));
    driver.shot("04b-context", cx).await;
    driver.key("escape", cx);
    assert_eq!(driver.screen(cx), "pdf");

    // 図を入れる。
    driver.go("\\section{結果}", cx);
    let fields = [("file", "figures/other.png"), ("caption", "ほかの例"), ("width", "50")];
    driver.form(Task::Figure, &fields, "05-figure", cx).await;
    driver.shot("06-changes", cx).await;
    driver.accept(cx);
    let text = driver.text("report.tex", cx);
    assert!(text.contains("\\includegraphics[width=0.5\\linewidth]{figures/other.png}"), "{text}");
    assert!(text.contains("\\caption{ほかの例}\\label{fig:other}"));

    // 確認で戻れば、ソースは変わらない。
    driver.form(Task::Table, &[("caption", "新しい表")], "07-table", cx).await;
    driver.key("escape", cx);
    assert_eq!(driver.screen(cx), "form");
    driver.key("escape", cx);
    assert_eq!(driver.text("report.tex", cx), text);
    // 入力した内容は、閉じた後に戻せる。
    assert_eq!(driver.screen(cx), "pdf");
    driver.shot("07a-closed", cx).await;
    driver.with(cx, |root, _, cx| {
        root.reopen_closed(cx);
        root.submit(cx);
        assert_eq!(root.screen(), "changes", "{:?}", root.message());
    });
    driver.key("escape", cx);
    driver.key("escape", cx);
    popups(driver, cx).await;

    // 数式、参照、見出し、コード。
    driver.go("前処理を", cx);
    pause(cx, 60).await;
    driver.with(cx, |root, window, cx| {
        root.show_form(Task::Formula, window, cx);
        let board = root.board().expect("数式の画面が出ない");
        board.update(cx, |board, cx| {
            board.write("E=mc", window, cx);
            board.name("eq:new", window, cx);
        });
    });
    driver.shot("08-formula", cx).await;
    driver.with(cx, |root, _, cx| {
        root.confirm_formula(cx);
        assert_eq!(root.screen(), "changes", "{:?}", root.message());
    });
    driver.accept(cx);
    driver.go("前処理を", cx);
    driver.form(Task::Reference, &[("label", "eq:new")], "09-reference", cx).await;
    driver.accept(cx);
    assert!(driver.text("report.tex", cx).contains("\\ref{eq:new}前処理を"));
    works(driver, cx).await;
    driver.go("\\section{考察}", cx);
    driver.form(Task::Heading, &[("title", "まとめ")], "10-heading", cx).await;
    driver.accept(cx);
    assert!(driver.text("report.tex", cx).contains("\\section{まとめ}"));
    driver.go("使用した器具を", cx);
    let fields =
        [("lines", "4-7"), ("caption", "関数"), ("style", "言語ごとに決める"), ("look", "カラー")];
    driver.form(Task::Code, &fields, "11-code", cx).await;
    driver.shot("12-code-changes", cx).await;
    driver.accept(cx);
    let main = driver.text("main.tex", cx);
    assert!(main.contains("\\lstdefinestyle") && main.contains("{color}"), "{main}");

    // 図の大きさと置き方。
    driver.go("\\caption{画像の例}", cx);
    let fields = [("size", "40"), ("caption", "入力画像の例"), ("above", "4")];
    driver.form(Task::EditFloat, &fields, "13-float", cx).await;
    driver.accept(cx);
    let text = driver.text("report.tex", cx);
    assert!(!driver.text("main.tex", cx).contains("{caption}"), "題の形が変わるパッケージを足した");
    assert!(text.contains("width=0.4\\linewidth") && text.contains("入力画像の例"), "{text}");

    // 幅の画面を出したまま表が消えても、落ちず、ほかの表に触れない。
    driver.go("初期 & 100", cx);
    pause(cx, 60).await;
    driver.with(cx, |root, window, cx| {
        root.edit_table(window, cx);
        root.show_width(cx);
    });
    let kept = driver.text("report.tex", cx);
    let all = te_core::document::Edit::new(0..kept.len(), "");
    driver.model(cx, |model, cx| model.edit(all, false, cx));
    pause(cx, 100).await;
    assert_eq!(driver.screen(cx), "width");
    driver.model(cx, |model, cx| model.undo(false, cx));
    assert_eq!(driver.text("report.tex", cx), kept);
    pause(cx, 100).await;
    driver.key("escape", cx);
    driver.key("escape", cx);

    // 中身のない表も開ける。
    let empty = te_core::document::Edit::insert(0, "\\begin{tabular}{cc}\\end{tabular}\n");
    driver.model(cx, |model, cx| {
        model.edit(empty, false, cx);
        model.show("report.tex", Some(3..3), cx);
    });
    driver.with(cx, |root, window, cx| root.edit_table(window, cx));
    pause(cx, 100).await;
    driver.model(cx, |model, cx| model.undo(false, cx));
    driver.key("escape", cx);

    // 表の編集。
    driver.go("初期 & 100", cx);
    pause(cx, 60).await;
    driver.with(cx, |root, window, cx| {
        root.edit_table(window, cx);
        assert_eq!(root.screen(), "grid");
        root.select_cell(1, 2, window, cx);
        root.fill_cell("0.75", window, cx);
        root.change_table(Change::InsertRow(3), window, cx);
        root.select_cell(3, 0, window, cx);
        root.fill_cell("最終", window, cx);
    });
    driver.shot("14-grid", cx).await;
    driver.with(cx, |root, _, cx| {
        root.confirm_table(cx);
        assert_eq!(root.screen(), "changes");
    });
    driver.shot("15-grid-changes", cx).await;
    driver.accept(cx);
    let text = driver.text("report.tex", cx);
    assert!(text.contains("初期 & 100 & 0.75\\\\") && text.contains("最終 &"), "{text}");

    // URL の貼り付け。
    driver.go("使用した器具を", cx);
    pause(cx, 60).await;
    // 普段のクリップボードの中身は、使った後に戻す。
    let kept = cx.update(|cx| cx.read_from_clipboard());
    cx.update(|cx| {
        cx.write_to_clipboard(ClipboardItem::new_string("https://example.com/a_b?x=1".into()))
    });
    driver.key("ctrl-v", cx);
    if let Some(kept) = kept {
        cx.update(|cx| cx.write_to_clipboard(kept));
    }
    assert!(driver.with(cx, |root, _, _| root.has_pasted_url()));
    driver.shot("16-pasted", cx).await;
    driver.form(Task::Url, &[("mode", "そのまま見せる")], "17-url", cx).await;
    driver.accept(cx);
    assert!(driver.text("report.tex", cx).contains("\\url{https://example.com/a_b?x=1}使用"));

    // エクスプローラーでコピーした画像を貼り付けると、写して「図を入れる」に出す。
    let picture = folder.join("コピーした画像.png");
    std::fs::copy(fixture().join("figures/other.png"), &picture).unwrap();
    driver.go("使用した器具を", cx);
    pause(cx, 60).await;
    let before = driver.text("report.tex", cx);
    let kept = cx.update(|cx| cx.read_from_clipboard());
    let mut command = Command::new("powershell");
    command.args(["-NoProfile", "-Command", "Set-Clipboard -LiteralPath $env:TE_PICTURE"]);
    command.env("TE_PICTURE", &picture);
    let status = cx.background_spawn(async move { command.status() }).await;
    assert!(status.is_ok_and(|status| status.success()), "ファイルをコピーできない");
    driver.key("ctrl-v", cx);
    if let Some(kept) = kept {
        cx.update(|cx| cx.write_to_clipboard(kept));
    }
    pause(cx, 100).await;
    assert_eq!(driver.screen(cx), "form");
    assert!(folder.join("文書/figures/コピーした画像.png").is_file(), "貼り付けた画像を写さない");
    assert_eq!(driver.text("report.tex", cx), before, "場所の文字を書き込んだ");
    driver.key("escape", cx);
    pause(cx, 100).await;

    // 句読点。
    driver.form(Task::Punctuation, &[("style", "，．")], "18-punctuation", cx).await;
    driver.accept(cx);
    assert!(!driver.text("report.tex", cx).contains('。'));

    // 変えた後も PDF になる。
    if tex {
        driver.build(cx).await;
        driver.go("枚数が少ない", cx);
        driver.key("ctrl-alt-j", cx);
        pause(cx, 900).await;
        driver.shot("19-sync", cx).await;
        let (file, line) = driver.model(cx, |model, cx| {
            let place = {
                let sync = model.built.as_ref().unwrap().sync.as_ref().expect("対応の記録がない");
                let path = model.built.as_ref().unwrap().folder.join("report.tex");
                let line = model
                    .project
                    .as_ref()
                    .unwrap()
                    .document("report.tex")
                    .unwrap()
                    .line_of(model.cursor);
                sync.forward(&te_core::synctex::key(&path), line).expect("PDF の場所がわからない")
            };
            model.show("main.tex", Some(0..0), cx);
            model.find_in_source(place.page, place.x + 2., place.y + place.height / 2., cx);
            let document = model.project.as_ref().unwrap().document(&model.current).unwrap();
            (model.current.clone(), document.line_of(model.cursor))
        });
        let text = driver.text("report.tex", cx);
        let expected = text.lines().position(|line| line.starts_with("枚数が少ない")).unwrap();
        assert_eq!(file, "report.tex");
        assert!(line.abs_diff(expected) <= 1, "PDF から別の行へ移る：{line} と {expected}");
    }

    // 検索。
    driver.with(cx, |root, window, cx| {
        root.find(window, cx);
        root.set_kind(2, cx);
    });
    driver.shot("20-search", cx).await;

    // 設定と、変更の記録。
    driver.with(cx, |root, _, cx| root.show_options(cx));
    driver.shot("21-options", cx).await;
    driver.model(cx, |model, cx| model.change_settings(cx, |s| s.theme = ThemeMode::Dark));
    driver.shot("22-options-dark", cx).await;

    // テンプレート。
    driver.with(cx, |root, _, cx| root.show_templates(cx));
    driver.shot("23-templates", cx).await;
    let bundled = driver.with(cx, |root, _, cx| {
        let found = root.has_packages();
        if found {
            root.open_package(0, cx);
        }
        found
    });
    if bundled {
        driver.shot("23a-bundled", cx).await;
    }
    let source = folder.join("配布");
    driver.with(cx, |root, _, cx| root.import(source, cx));
    until("取り込みが終わる", 20, cx, |cx| {
        driver.with(cx, |root, _, _| root.package_name() == Some("配布"))
    })
    .await;
    driver.shot("24-template", cx).await;
    if tex {
        driver.with(cx, |root, _, cx| root.try_package(cx));
        until("試しの PDF", 120, cx, |cx| {
            driver.with(cx, |root, _, _| root.trial_result().is_some())
        })
        .await;
        driver.shot("25-trial", cx).await;
        assert_eq!(driver.with(cx, |root, _, _| root.trial_result()), Some(true));
    }
    driver.with(cx, |root, _, cx| root.approve(cx));
    driver.shot("26-approved", cx).await;

    // 保存すると、変わっていないファイルはそのまま残る。
    assert!(driver.model(cx, |model, cx| model.save(cx)));
    let made = folder.join("作った文書");
    let place = made.clone();
    std::fs::create_dir(&made).unwrap();
    driver.with(cx, |root, window, cx| {
        root.show_create(None, window, cx);
        root.base_create(Some("配布"), cx);
        root.create_in(place, cx);
        root.run_create(cx);
        assert_eq!(root.create_message(), None);
    });
    until("作った文書が開く", 20, cx, |cx| {
        driver.model(cx, |model, _| {
            model.project.as_ref().is_some_and(|project| project.folder.ends_with("作った文書"))
        })
    })
    .await;
    driver.shot("27-created", cx).await;
    let copied = std::fs::read(made.join("report.tex")).unwrap();
    assert_eq!(copied, std::fs::read(fixture().join("report.tex")).unwrap(), "原本と違う");
}

/// 空の文書とテンプレートから、新しい文書を作る。
async fn new(driver: &Driver, folder: &Path, tex: bool, cx: &mut AsyncApp) {
    pause(cx, 400).await;
    driver.shot("30-welcome", cx).await;
    let place = folder.join("置き場所");
    std::fs::create_dir_all(place.join("使用中")).unwrap();
    std::fs::write(place.join("使用中/main.tex"), "利用者のファイル").unwrap();

    // 何も開いていなくても、キーで出して、Esc で閉じられる。
    driver.key("ctrl-n", cx);
    assert!(driver.with(cx, |root, _, _| root.is_creating()));
    pause(cx, 60).await;
    driver.key("escape", cx);
    assert!(!driver.with(cx, |root, _, _| root.is_creating()));
    pause(cx, 60).await;
    driver.key("ctrl-n", cx);

    // テンプレートの画面を開いている間も、閉じた後も、キーが届く。
    driver.key("escape", cx);
    pause(cx, 60).await;
    driver.with(cx, |root, _, cx| root.show_templates(cx));
    for _ in 0..2 {
        pause(cx, 100).await;
        driver.key("ctrl-n", cx);
        assert!(driver.with(cx, |root, _, _| root.is_creating()), "キーが届かない");
        pause(cx, 100).await;
        driver.key("escape", cx);
        pause(cx, 100).await;
        driver.key("escape", cx);
    }
    assert_eq!(driver.screen(cx), "pdf");
    pause(cx, 100).await;
    driver.key("ctrl-n", cx);
    assert!(driver.with(cx, |root, _, _| root.is_creating()));

    // 場所を選ぶまでは作らず、同じ名前のファイルがあれば何も書かない。
    driver.shot("31-new", cx).await;
    driver.key("enter", cx);
    let message =
        |cx: &mut AsyncApp| driver.with(cx, |root, _, _| root.create_message().map(str::to_owned));
    assert_eq!(message(cx).as_deref(), Some("場所を選んでください"));
    for (at, expected) in [
        (folder.join("ない場所"), "この場所は見つかりません"),
        (place.join("使用中"), "このフォルダには、すでに「main.tex」があります"),
    ] {
        driver.with(cx, |root, _, cx| root.create_in(at, cx));
        pause(cx, 60).await;
        driver.key("enter", cx);
        assert_eq!(message(cx).as_deref(), Some(expected));
    }
    driver.shot("32-taken", cx).await;
    let kept = std::fs::read(place.join("使用中/main.tex")).unwrap();
    assert_eq!(kept, "利用者のファイル".as_bytes());
    assert_eq!(std::fs::read_dir(place.join("使用中")).unwrap().count(), 1);
    let report = place.join("レポート");
    std::fs::create_dir(&report).unwrap();
    std::fs::write(report.join("データ.csv"), "1").unwrap();
    let at = report.clone();
    driver.with(cx, |root, _, cx| root.create_in(at, cx));
    pause(cx, 60).await;

    // 空の文書を作り、そのまま書き始める。
    driver.key("enter", cx);
    until("空の文書が開く", 10, cx, |cx| {
        driver.model(cx, |model, _| model.project.is_some())
    })
    .await;
    pause(cx, 600).await;
    assert!(!driver.with(cx, |root, _, _| root.is_creating()));
    if tex {
        // 本文がまだないことを、失敗として知らせない。
        until("最初の組みが始まる", 10, cx, |cx| {
            driver.model(cx, |model, _| model.is_building())
        })
        .await;
        until("最初の組みが終わる", 120, cx, |cx| {
            driver.model(cx, |model, _| !model.is_building())
        })
        .await;
        assert_eq!(driver.model(cx, |model, _| model.notice.clone()), None);
        assert!(driver.model(cx, |model, _| model.problems()).is_empty());
        driver.shot("32b-empty", cx).await;
    }
    driver.key("a", cx);
    let text = driver.text("main.tex", cx);
    let mut expected = te_core::create::BLANK.to_owned();
    expected.insert(te_core::create::BLANK_START, 'a');
    assert_eq!(text, expected, "書き始める所が違う");
    assert!(report.join("main.tex").is_file(), "選んだフォルダに直接置いていない");
    assert_eq!(std::fs::read_to_string(report.join("データ.csv")).unwrap(), "1");
    if tex {
        assert_eq!(driver.model(cx, |model, _| model.engine()), Some("lualatex".into()));
        driver.build(cx).await;
        pause(cx, 600).await;
    }
    driver.shot("33-blank", cx).await;

    // テンプレートを取り込んで承認すると、その画面から選んだ状態で作れる。
    let source = folder.join("配布");
    driver.with(cx, |root, _, cx| root.import(source, cx));
    until("取り込みが終わる", 20, cx, |cx| {
        driver.with(cx, |root, _, _| root.package_name() == Some("配布"))
    })
    .await;
    driver.with(cx, |root, _, cx| root.approve(cx));
    driver.key("b", cx);
    let unsaved = driver.text("main.tex", cx);
    let target = place.join("配布");
    std::fs::create_dir(&target).unwrap();
    driver.with(cx, |root, window, cx| {
        root.run_menu("新しい文書", window, cx);
        assert!(root.is_creating() && root.created_from().is_none());
        root.close_create(cx);
        root.create_from_detail(window, cx);
        assert_eq!(root.created_from(), Some("配布"));
        root.create_in(target, cx);
    });
    driver.shot("34-template", cx).await;

    // 開いている文書を保存できなければ、作らない。
    let open = place.join("レポート/main.tex");
    let lock = |on: bool| {
        let mut permissions = std::fs::metadata(&open).unwrap().permissions();
        permissions.set_readonly(on);
        std::fs::set_permissions(&open, permissions).unwrap();
    };
    lock(true);
    driver.with(cx, |root, _, cx| {
        root.run_create(cx);
        assert_eq!(root.create_message(), Some("「main.tex」を保存できません"));
    });
    assert_eq!(std::fs::read_dir(place.join("配布")).unwrap().count(), 0);
    lock(false);
    driver.with(cx, |root, _, cx| {
        root.run_create(cx);
        assert_eq!(root.create_message(), None);
    });
    until("作った文書が開く", 20, cx, |cx| {
        driver.model(cx, |model, _| {
            model.project.as_ref().is_some_and(|project| project.folder.ends_with("配布"))
        })
    })
    .await;
    assert_eq!(std::fs::read_to_string(&open).unwrap(), unsaved, "未保存の変更が消えた");
    for file in ["main.tex", "report.tex"] {
        let copied = std::fs::read(place.join("配布").join(file)).unwrap();
        assert_eq!(copied, std::fs::read(fixture().join(file)).unwrap(), "原本と違う：{file}");
    }
    assert!(driver.model(cx, |model, _| model.package.is_some()), "テンプレートが付いていない");
}

/// 画像の置き場所と、下のフォルダにある配布物。
async fn image(driver: &Driver, folder: &Path, tex: bool, cx: &mut AsyncApp) {
    let place = folder.join("置き場所");
    std::fs::create_dir_all(&place).unwrap();
    let home = folder.join("文書");
    driver.model(cx, |model, cx| model.open(&home.join("main.tex"), cx));
    until("文書が開く", 10, cx, |cx| driver.model(cx, |model, _| model.project.is_some())).await;
    driver.key("escape", cx);

    // 外から加えた画像は、figures に入る。
    let picture = folder.join("外の画像.png");
    std::fs::copy(fixture().join("figures/other.png"), &picture).unwrap();
    driver.with(cx, |root, window, cx| {
        root.show_form(Task::Figure, window, cx);
        root.add_file(&picture, cx);
    });
    assert!(home.join("figures/外の画像.png").is_file(), "figures に入らない");
    driver.key("escape", cx);
    pause(cx, 400).await;

    // 窓の外から落とすと、写して、落とした所に入れる画面が開く。
    let dropped = folder.join("落とした画像.png");
    std::fs::write(&dropped, [&std::fs::read(&picture).unwrap()[..], b"x"].concat()).unwrap();
    driver.model(cx, |model, cx| model.show("report.tex", Some(0..0), cx));
    pause(cx, 300).await;
    driver.drop_files(vec![dropped.clone()], 300., cx).await;
    assert_eq!(driver.screen(cx), "form");
    assert!(home.join("figures/落とした画像.png").is_file(), "落とした画像を写さない");
    assert!(driver.model(cx, |model, _| model.cursor) > 0, "落とした所へ移らない");
    driver.shot("35-dropped", cx).await;
    // 開いている画面の上に落としても、画面は増えない。
    driver.drop_files(vec![picture.clone()], 1100., cx).await;
    assert_eq!(driver.with(cx, |root, _, _| root.screens().len()), 1);
    driver.with(cx, |root, _, cx| {
        root.submit(cx);
        assert_eq!(root.screen(), "changes", "{:?}", root.message());
    });
    driver.accept(cx);
    let text = driver.text("report.tex", cx);
    assert!(text.contains("{figures/外の画像.png}"), "{text}");
    // 画像でないものは、何も変えずに知らせる。
    driver.drop_files(vec![folder.join("文書/main.tex")], 300., cx).await;
    let notice = driver.model(cx, |model, _| model.notice.clone());
    assert_eq!(notice.as_deref(), Some("ここに入れられるのは画像だけです"));
    assert_eq!(driver.text("report.tex", cx), text);

    // TeX が下のフォルダにある配布物から作っても、選んだフォルダが文書になり、設定も付く。
    let deep = folder.join("深い配布");
    std::fs::create_dir_all(deep.join("tex")).unwrap();
    std::fs::create_dir_all(deep.join("資料")).unwrap();
    std::fs::write(deep.join("tex/m.tex"), te_core::create::BLANK).unwrap();
    std::fs::write(deep.join("資料/読んで.txt"), "x").unwrap();
    driver.with(cx, |root, _, cx| root.import(deep, cx));
    until("取り込みが終わる", 20, cx, |cx| {
        driver.with(cx, |root, _, _| root.package_name() == Some("深い配布"))
    })
    .await;
    driver.with(cx, |root, _, cx| root.approve(cx));
    let deep = place.join("深い文書");
    std::fs::create_dir(&deep).unwrap();
    driver.with(cx, |root, window, cx| {
        root.create_from_detail(window, cx);
        root.create_in(deep.clone(), cx);
        root.run_create(cx);
        assert_eq!(root.create_message(), None);
    });
    driver.model(cx, |model, _| {
        let project = model.project.as_ref().unwrap();
        assert!(project.folder.ends_with("深い文書"), "{}", project.folder.display());
        assert_eq!(project.root(), Some("tex/m.tex"));
        assert!(model.package.is_some(), "テンプレートが付いていない");
        assert_eq!(model.current, "tex/m.tex");
    });
    pause(cx, 300).await;

    // 最初に読むファイルが下のフォルダにあれば、画像も PDF もその隣に置く。
    let inner = folder.join("入れ子");
    std::fs::create_dir_all(inner.join("tex")).unwrap();
    let body = te_core::create::BLANK.replace("\n\n\n\n", "\n\n本文\n\n");
    std::fs::write(inner.join("tex/r.tex"), body).unwrap();
    driver.model(cx, |model, cx| {
        assert!(model.save(cx));
        model.open(&inner, cx);
        let text = model.project.as_ref().unwrap().document("tex/r.tex").unwrap().text();
        let at = text.find("本文").unwrap();
        model.show("tex/r.tex", Some(at..at), cx);
    });
    pause(cx, 300).await;
    driver.with(cx, |root, window, cx| {
        root.show_form(Task::Figure, window, cx);
        root.add_file(&picture, cx);
        root.submit(cx);
        assert_eq!(root.screen(), "changes", "{:?}", root.message());
    });
    driver.accept(cx);
    assert!(inner.join("tex/figures/外の画像.png").is_file(), "tex の隣に写さない");
    let text = driver.text("tex/r.tex", cx);
    assert!(text.contains("{figures/外の画像.png}"), "{text}");
    if tex {
        driver.build(cx).await;
        assert!(
            driver
                .model(cx, |model, _| model.problems())
                .iter()
                .all(|p| { p.severity != te_core::rules::Severity::Error })
        );
    }
}

/// 新しい版への引き継ぎと、共通の決まりの取り出し・継承。
async fn kits(driver: &Driver, folder: &Path, cx: &mut AsyncApp) {
    let root_file = "\\documentclass{jarticle}\n\\begin{document}\n\\end{document}\n";
    let style = "\\newcommand{\\fref}[1]{図\\ref{#1}}\n";
    let rule = |id: &str, body: &str, source: &str| {
        format!(
            "[[rule]]\nid = \"{id}\"\n{body}\nbasis = \"confirmed\"\nstatus = \"verified\"\nsource = \"{source}\"\n"
        )
    };
    let rules = rule(
        "depth",
        "description = \"見出しは三階層まで\"\naction = \"heading_depth\"\nlevel = 4",
        "main.tex",
    ) + &rule(
        "fref",
        "description = \"図を参照する\"\naction = \"reference\"\ncommand = \"fref\"",
        "kit.sty",
    );
    let make = |name: &str, style: &str| {
        let place = folder.join(name).join("レポート");
        std::fs::create_dir_all(&place).unwrap();
        std::fs::write(place.join("main.tex"), root_file).unwrap();
        std::fs::write(place.join("kit.sty"), style).unwrap();
        folder.join(name)
    };
    let import = async |source: PathBuf, name: &'static str, cx: &mut AsyncApp| {
        driver.with(cx, |root, _, cx| root.import(source, cx));
        until("取り込みが終わる", 20, cx, |cx| {
            driver.with(cx, |root, _, _| root.package_name() == Some(name))
        })
        .await;
    };
    // 前の年の版と、同じ決まりを持つ別の版を登録する。
    for (name, id) in [("kit2025", "2025"), ("kitB", "b")] {
        import(make(name, style), if id == "b" { "kitB" } else { "kit2025" }, cx).await;
        let answer = folder.join(format!("answer-{id}"));
        std::fs::create_dir_all(answer.join("rules")).unwrap();
        std::fs::write(answer.join("rules/a.toml"), &rules).unwrap();
        driver.with(cx, |root, _, cx| {
            root.import_answer(answer, cx);
            root.trust_rules(cx);
            root.approve(cx);
        });
    }
    let next = make("kit2026", &style.replace('図', "Fig."));
    std::fs::write(next.join("レポート/要領.txt"), "2026年度").unwrap();
    import(next, "kit2026", cx).await;
    driver.with(cx, |root, _, cx| root.show_versions(cx));
    driver.shot("28-versions", cx).await;
    let old = driver.with(cx, |root, _, cx| {
        let at = root.version_names().iter().position(|name| name == "kit2025").unwrap();
        root.compare_with(Some(at), cx);
        at
    });
    until("版を比べ終わる", 20, cx, |cx| {
        driver.with(cx, |root, _, _| root.difference().is_some())
    })
    .await;
    driver.shot("28a-difference", cx).await;
    driver.with(cx, |root, _, cx| {
        let found = root.difference().unwrap();
        assert_eq!(found.carry, ["depth"]);
        assert_eq!(found.recheck.len(), 1);
        root.carry_rules(cx);
        assert_eq!(root.package_name(), Some("kit2026"), "{old}");
    });
    driver.shot("28b-carried", cx).await;
    // 別の版の違いを開いたままでも、いま見ている版の違いを出す。
    let other = make("kit2027", &style.replace('図', "図 "));
    import(other, "kit2027", cx).await;
    driver.with(cx, |root, _, cx| {
        root.show_versions(cx);
        assert_eq!(root.versions_of(), Some("kit2027"));
    });

    driver.with(cx, |root, _, cx| {
        root.show_templates(cx);
        root.show_common(cx);
        for key in ["kit2025@1", "kitb@1"] {
            root.choose_common(key, cx);
        }
    });
    driver.shot("29-common", cx).await;
    driver.with(cx, |root, _, cx| {
        root.make_common(cx);
        assert_eq!(root.package_name(), Some("共通の決まり"));
        root.approve(cx);
    });
    driver.shot("29a-made", cx).await;
    driver.with(cx, |root, _, cx| {
        root.inherit_common(cx);
        let at = root.package_keys().iter().position(|key| key == "kit2025@2").unwrap();
        root.open_package(at, cx);
    });
    driver.shot("29b-inherited", cx).await;
}

/// 図・表・コードを同時に開き、順に加えて、取り消す。
async fn popups(driver: &Driver, cx: &mut AsyncApp) {
    let before = driver.text("report.tex", cx);
    driver.go("産業用カメラ", cx);
    pause(cx, 60).await;
    driver.with(cx, |root, window, cx| {
        root.edit_table(window, cx);
        root.select_cell(2, 1, window, cx);
        root.fill_cell("別の会社", window, cx);
        root.confirm_table(cx);
        assert_eq!(root.screen(), "changes", "{:?}", root.message());
    });
    driver.go("前処理を", cx);
    driver.with(cx, |root, window, cx| {
        root.show_form(Task::Figure, window, cx);
        root.fill_field("file", "figures/other.png", window, cx);
        root.fill_field("caption", "同時に開いた図", window, cx);
        root.submit(cx);
        root.show_form(Task::Code, window, cx);
        root.fill_field("caption", "同時に開いたコード", window, cx);
        // 同じものは増やさず、上へ移す。
        root.show_form(Task::Figure, window, cx);
        assert_eq!(root.screens(), ["form", "form", "grid"]);
    });
    driver.shot("07b-three", cx).await;
    driver.with(cx, |root, _, cx| root.widen(true, cx));
    driver.shot("07c-wide", cx).await;
    let resize = |width: f32, height: f32, cx: &mut AsyncApp| {
        driver.with(cx, |_, window, _| window.resize(gpui::size(gpui::px(width), gpui::px(height))))
    };
    for (width, height, name) in [(1280., 800., "07d-1280"), (820., 480., "07e-820")] {
        resize(width, height, cx);
        pause(cx, 300).await;
        driver.shot(name, cx).await;
    }
    resize(1440., 900., cx);
    // カーソルを動かすと、出している差分の場所も変わる。
    driver.go("\\section{考察}", cx);
    pause(cx, 100).await;
    driver.accept(cx);
    pause(cx, 100).await;
    let text = driver.text("report.tex", cx);
    let (figure, next) = (text.find("同時に開いた図").unwrap(), text.find("\\section{考察}"));
    assert!(text.find("使用した器具を").unwrap() < figure && figure < next.unwrap(), "{text}");
    // 上に図が入っても、表は元の表のまま。
    driver.with(cx, |root, _, _| root.activate("grid"));
    driver.accept(cx);
    let text = driver.text("report.tex", cx);
    assert!(text.contains("& 別の会社 & LED-80"), "{text}");
    driver.with(cx, |root, _, cx| root.submit(cx));
    // カーソルをコードの中へ動かすと、理由を出して入れない。
    pause(cx, 60).await;
    driver.model(cx, |model, cx| {
        let edit = te_core::document::Edit::insert(0, "% 注釈\n");
        model.edit(edit, false, cx);
        model.show("report.tex", Some(5..5), cx);
    });
    pause(cx, 60).await;
    driver.with(cx, |root, _, _| {
        assert_eq!(root.screen(), "form");
        assert_eq!(root.message(), Some("コメントの中には入れられません"));
    });
    for _ in 0..3 {
        driver.model(cx, |model, cx| model.undo(false, cx));
    }
    assert_eq!(driver.text("report.tex", cx), before);
    driver.key("escape", cx);
    pause(cx, 60).await;
    driver.with(cx, |root, _, cx| {
        assert_eq!(root.screen(), "pdf");
        root.forget(cx);
    });
}

/// 文献を引用し、足し、名前を変え、消す。最後に元へ戻す。
async fn works(driver: &Driver, cx: &mut AsyncApp) {
    let before = driver.text("report.tex", cx);
    driver.go("前処理を", cx);
    let open = |cx: &mut AsyncApp| {
        driver.with(cx, |root, window, cx| root.show_form(Task::Cite, window, cx));
        assert_eq!(driver.screen(cx), "works");
    };
    open(cx);
    let fields = [("著者名", "山田"), ("書名", "回路の本"), ("発行年", "2020")];
    driver.form(Task::AddWork, &fields, "10b-work", cx).await;
    driver.accept(cx);
    let text = driver.text("report.tex", cx);
    let added = "  \\bibitem{book1} 山田，『回路の本』，【出版社】，2020．\n";
    assert_eq!(text.replace(added, ""), before, "ほかの所が変わった");
    pause(cx, 60).await;
    driver.with(cx, |root, _, cx| {
        root.pick_work("book1", cx);
        root.pick_work("book", cx);
    });
    driver.shot("10a-works", cx).await;
    driver.with(cx, |root, _, cx| root.submit(cx));
    driver.accept(cx);
    let text = driver.text("report.tex", cx);
    assert!(text.contains("\\cite{book1,book}前処理を"), "{text}");
    open(cx);
    driver.with(cx, |root, window, cx| {
        root.edit_work("book", window, cx);
        root.fill_field("key", "first", window, cx);
        root.submit(cx);
        assert_eq!(root.message(), None);
    });
    driver.accept(cx);
    let text = driver.text("report.tex", cx);
    assert!(text.contains("\\cite{book1,first}") && text.contains("\\bibitem{first} 著者名"));
    assert!(!text.contains("{book}"), "引用が古い名前のまま：{text}");
    pause(cx, 60).await;
    driver.with(cx, |root, window, cx| {
        root.edit_work("first", window, cx);
        root.fill_field("delete", "on", window, cx);
    });
    driver.shot("10c-delete", cx).await;
    driver.with(cx, |root, _, cx| root.submit(cx));
    driver.accept(cx);
    assert!(!driver.text("report.tex", cx).contains("\\bibitem{first}"));
    driver.with(cx, |root, _, cx| root.forget(cx));
    for _ in 0..4 {
        driver.model(cx, |model, cx| model.undo(false, cx));
    }
    assert_eq!(driver.text("report.tex", cx), before);
    pause(cx, 60).await;
}

/// 入力に合わせた更新と、出力。
async fn pdf(driver: &Driver, folder: &Path, part: &str, cx: &mut AsyncApp) {
    pause(cx, 400).await;
    let root = folder.join("文書/main.tex");
    driver.model(cx, |model, cx| model.open(&root, cx));
    driver.key("escape", cx);
    if part == "kits" {
        return kits(driver, folder, cx).await;
    }
    driver.build(cx).await;
    match part {
        "live" => live(driver, folder, cx).await,
        "export" => export(driver, folder, cx).await,
        _ => {
            mistakes(driver, cx).await;
            pages(driver, cx).await;
        }
    }
}

/// 保存していない入力が PDF に出て、元のファイルは変わらない。
async fn live(driver: &Driver, folder: &Path, cx: &mut AsyncApp) {
    let file = folder.join("文書/report.tex");
    let disk = std::fs::read(&file).unwrap();
    let before = driver.text("report.tex", cx);
    let run = |cx: &mut AsyncApp| {
        driver.model(cx, |model, _| model.built.as_ref().map_or(0, |built| built.run))
    };
    let fresh =
        |cx: &mut AsyncApp| driver.model(cx, |model, _| !model.is_building() && !model.is_stale());
    driver.go("画像を分類する", cx);
    let first = run(cx);
    driver.key("a", cx);
    until("入力だけで更新される", 60, cx, |cx| run(cx) > first && fresh(cx)).await;
    // 入力を続けていても、更新される。
    let (second, start) = (run(cx), Instant::now());
    until("入力中に更新される", 60, cx, |cx| {
        driver.key("a", cx);
        std::thread::sleep(Duration::from_millis(60));
        run(cx) > second
    })
    .await;
    println!("入力を続けて {:.1} 秒で更新", start.elapsed().as_secs_f32());
    // 閉じていない間は組まず、前の PDF を残す。
    until("続きが組み終わる", 60, cx, |cx| fresh(cx)).await;
    let typed = driver.text("report.tex", cx);
    driver.model(cx, |model, cx| {
        model.edit(te_core::document::Edit::insert(0, "{"), false, cx);
    });
    pause(cx, 1500).await;
    let state = driver.model(cx, |model, _| (model.is_building(), model.pdf_notice()));
    assert_eq!(state, (false, Some("変更前の PDF です")));
    driver.shot("19a-unclosed", cx).await;
    driver.model(cx, |model, cx| {
        let all = 0..typed.len() + 1;
        model.edit(te_core::document::Edit::new(all, before.clone()), false, cx);
    });
    assert_eq!(std::fs::read(&file).unwrap(), disk, "保存していないのに、元のファイルが変わった");

    // 画像が外で変わったら、入力がなくても組み直す。
    until("元に戻した本文で組み終わる", 60, cx, |cx| fresh(cx)).await;
    driver.key("f5", cx);
    pause(cx, 1300).await;
    driver.shot("19g-card", cx).await;
    until("F5 で組み終わる", 60, cx, |cx| fresh(cx)).await;
    pause(cx, 900).await;
    assert_eq!(driver.with(cx, |root, _, cx| root.progress(cx)), 0., "終わった後も出ている");
    pause(cx, 2500).await;
    let third = run(cx);
    let figures = folder.join("文書/figures");
    std::fs::copy(figures.join("other.png"), figures.join("sample.png")).unwrap();
    until("画像の変更で更新される", 60, cx, |cx| run(cx) > third && fresh(cx)).await;
}

/// 警告、上書き、失敗を通って、選んだ場所に PDF を置く。
async fn export(driver: &Driver, folder: &Path, cx: &mut AsyncApp) {
    let target = folder.join("提出");
    std::fs::create_dir_all(&target).unwrap();
    std::fs::write(target.join("報告.pdf"), "利用者のファイル").unwrap();
    let place = target.clone();
    let before = driver.text("report.tex", cx);
    let missing = te_core::document::Edit::insert(0, "\\ref{none}");
    driver.model(cx, |model, cx| model.edit(missing, false, cx));
    driver.key("ctrl-shift-e", cx);
    driver.with(cx, |root, window, cx| {
        assert!(root.is_exporting());
        root.change_export(cx, |settings, folder| {
            *folder = place;
            settings.open_pdf = false;
        });
        root.name_export("a/b", window, cx);
        root.run_export(cx);
        assert_eq!(root.export_message(), Some("このファイル名は使えません"));
        root.name_export("報告.pdf", window, cx);
    });
    let count = driver.model(cx, |model, _| model.export_warnings().len());
    assert_eq!(count, 1, "見つからない参照を出さない");
    driver.shot("19b-export", cx).await;

    // エラーで組めなければ、何も置かない。
    let bad = te_core::document::Edit::insert(0, "\\undefinedcommand ");
    driver.model(cx, |model, cx| model.edit(bad, false, cx));
    driver.with(cx, |root, _, cx| root.run_export(cx));
    until("失敗が伝わる", 120, cx, |cx| {
        driver.with(cx, |root, _, _| root.export_message().is_some())
    })
    .await;
    driver.shot("19c-failed", cx).await;
    assert_eq!(std::fs::read(target.join("報告.pdf")).unwrap(), "利用者のファイル".as_bytes());
    driver.model(cx, |model, cx| {
        let now = model.project.as_ref().unwrap().document("report.tex").unwrap().text().len();
        model.edit(te_core::document::Edit::new(0..now, before), false, cx);
    });
    driver.with(cx, |root, _, cx| root.run_export(cx));
    // 進みぐあいは、戻らずに進む。
    let mut last = 0.;
    for name in ["19e-progress", "19f-progress"] {
        pause(cx, 1200).await;
        let now = driver.with(cx, |root, _, cx| root.progress(cx));
        assert!(now >= last, "{now} < {last}");
        last = now;
        driver.shot(name, cx).await;
    }
    assert!(last > 0.1, "進みぐあいが出ない");
    until("出力が終わる", 120, cx, |cx| {
        driver.with(cx, |root, _, _| !root.is_exporting() || root.export_message().is_some())
    })
    .await;
    assert_eq!(driver.with(cx, |root, _, _| root.export_message().map(str::to_owned)), None);
    let left: Vec<_> = std::fs::read_dir(&target).unwrap().flatten().collect();
    assert_eq!(left.len(), 1, "途中のファイルが残った");
    assert!(std::fs::read(target.join("報告.pdf")).unwrap().starts_with(b"%PDF"));
    assert!(!folder.join("文書/.texeditor/build").exists());
    driver.shot("19d-exported", cx).await;
}

/// TeX のエラーを、図解と日本語で説明する。
async fn mistakes(driver: &Driver, cx: &mut AsyncApp) {
    let before = driver.text("report.tex", cx);
    let bad = te_core::document::Edit::insert(0, "\\undefinedcommand ");
    driver.model(cx, |model, cx| model.edit(bad, false, cx));
    let find = |model: &tex_editor::model::Model| {
        model.problems().into_iter().find(|problem| problem.rule == "tex-error")
    };
    until("エラーが出る", 60, cx, |cx| driver.model(cx, |model, _| find(model).is_some())).await;
    let problem = driver.model(cx, |model, _| find(model).unwrap());
    assert_eq!(problem.message, "コマンド「\\undefinedcommand」が定義されていません");
    let line = problem.log_line.unwrap();
    let log = driver.model(cx, |model, _| model.log.lines().nth(line).unwrap().to_owned());
    assert!(log.contains("Undefined control sequence"), "{log}");
    driver.with(cx, |root, _, cx| assert!(root.show_problem("tex-error", cx)));
    driver.shot("20a-error", cx).await;
    pause(cx, 4500).await;
    driver.shot("20b-error", cx).await;
    driver.with(cx, |root, _, cx| root.show_log(Some(line), cx));
    driver.model(cx, |model, cx| {
        model.change_settings(cx, |s| s.theme = tex_editor::settings::ThemeMode::Dark);
    });
    driver.shot("20c-log", cx).await;
    driver.key("escape", cx);
    driver.key("escape", cx);
    assert_eq!(driver.screen(cx), "pdf");
    driver.model(cx, |model, cx| {
        model.change_settings(cx, |s| s.theme = tex_editor::settings::ThemeMode::Light);
        let now = model.project.as_ref().unwrap().document("report.tex").unwrap().text().len();
        model.edit(te_core::document::Edit::new(0..now, before), false, cx);
    });
}

/// 表とコードを、ページをまたげる形に変えて組む。
async fn pages(driver: &Driver, cx: &mut AsyncApp) {
    let fresh =
        |cx: &mut AsyncApp| driver.model(cx, |model, _| !model.is_building() && !model.is_stale());
    until("元の本文で組み終わる", 60, cx, |cx| fresh(cx)).await;
    let before = driver.text("report.tex", cx);
    driver.go("\\lstinputlisting", cx);
    let fields = [("mode", "行で分ける"), ("ranges", "1-4, 5-10")];
    driver.form(Task::PageCode, &fields, "21a-code", cx).await;
    driver.accept(cx);
    driver.go("方法 & 枚数", cx);
    driver.form(Task::LongTable, &[("repeat", "（続き）")], "21b-table", cx).await;
    driver.shot("21c-changes", cx).await;
    driver.accept(cx);
    let text = driver.text("report.tex", cx);
    assert!(text.contains("firstline=5,lastline=10,firstnumber=5"), "{text}");
    assert!(text.contains("\\begin{longtable}{lrr}"), "{text}");
    assert!(driver.text("main.tex", cx).contains("\\usepackage{longtable}"));
    until("分けた本文で組み終わる", 60, cx, |cx| fresh(cx)).await;
    let failed = driver.model(cx, |model, _| {
        model.problems().into_iter().find(|problem| problem.rule == "tex-error")
    });
    assert_eq!(failed, None);
    driver.model(cx, |model, cx| {
        model.undo(false, cx);
        model.undo(false, cx);
    });
    assert_eq!(driver.text("report.tex", cx), before);
    until("元に戻した本文で組み終わる", 60, cx, |cx| fresh(cx)).await;
    compare(driver, cx).await;
}

/// 後ろのページの1語だけを変えて組み、違うページだけが出ることを確かめる。
async fn compare(driver: &Driver, cx: &mut AsyncApp) {
    let text = driver.text("report.tex", cx);
    let word = "明るさ";
    let at = text.rfind(word).unwrap();
    let edit = Edit { range: at..at + word.len(), text: "大きさ".into() };
    let edits = [("report.tex".to_owned(), vec![edit])].into();
    assert!(driver.model(cx, |model, cx| model.apply(edits, "1語を変える", cx)));
    until("1語を変えて組み終わる", 60, cx, |cx| {
        driver.model(cx, |model, _| !model.is_building() && !model.is_stale())
    })
    .await;
    let pages = driver.model(cx, |model, _| model.built.as_ref().unwrap().pdf.pages.len());
    assert!(pages > 1);
    driver.with(cx, |root, _, cx| root.show_compare(cx));
    let compared = |cx: &mut AsyncApp| driver.with(cx, |root, _, _| root.compared());
    until("比べ終わる", 20, cx, |cx| compared(cx).is_some()).await;
    assert_eq!(compared(cx).unwrap(), [(Some(pages - 1), Some(pages - 1))]);
    pause(cx, 600).await;
    driver.shot("22-compare", cx).await;
    driver.key("escape", cx);
    driver.model(cx, |model, cx| model.undo(false, cx));
}

/// 長い文書で、1字を入れてから描き終わるまでと、調べ直しの時間を測る（`TE_MEASURE`）。
async fn measure(driver: &Driver, folder: &Path, cx: &mut AsyncApp) {
    let report = std::fs::read_to_string(fixture().join("report.tex")).unwrap();
    let body: String = (0..100)
        .map(|n| {
            let part = report.split("\\begin{thebibliography}").next().unwrap();
            ["eq:conv", "fig:sample", "tab:result", "tab:equipment"]
                .into_iter()
                .fold(part.to_owned(), |text, label| text.replace(label, &format!("{label}{n}")))
        })
        .collect();
    let long = folder.join("長い文書");
    std::fs::create_dir_all(&long).unwrap();
    let head = "\\documentclass{article}\n\\begin{document}\n";
    std::fs::write(long.join("main.tex"), format!("{head}{body}\\end{{document}}\n")).unwrap();
    driver.model(cx, |model, cx| model.open(&long.join("main.tex"), cx));
    until("長い文書が開く", 20, cx, |cx| {
        driver.model(cx, |model, _| model.project.is_some())
    })
    .await;
    let text = driver.text("main.tex", cx);
    let (at, _) = text.match_indices("画像を分類").nth(50).unwrap();
    driver.model(cx, |model, cx| model.show("main.tex", Some(at..at), cx));
    pause(cx, 500).await;
    let mut times = Vec::new();
    for _ in 0..40 {
        let (sender, receiver) = futures::channel::oneshot::channel();
        let start = Instant::now();
        driver.key("a", cx);
        driver.with(cx, move |_, window, _| {
            window.on_next_frame(move |window, _| {
                window.on_next_frame(move |_, _| _ = sender.send(start.elapsed()));
            });
        });
        times.push(receiver.await.unwrap());
        pause(cx, 30).await;
    }
    times.sort();
    let start = Instant::now();
    driver.model(cx, |model, _| model.check());
    println!(
        "{} 行：入力から表示まで 中央値 {:.1} ms、最大 {:.1} ms。調べ直し {:.1} ms",
        text.lines().count(),
        times[20].as_secs_f32() * 1000.,
        times[39].as_secs_f32() * 1000.,
        start.elapsed().as_secs_f32() * 1000.
    );
}

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixture")
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let target = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// 同時に進められる部分。それぞれ別の窓と、別のフォルダで動く。
/// 検索と置換、入力の候補。
async fn input(driver: &Driver, folder: &Path, cx: &mut AsyncApp) {
    let root = folder.join("文書/main.tex");
    driver.model(cx, |model, cx| model.open(&root, cx));
    until("文書が開く", 10, cx, |cx| driver.model(cx, |model, _| model.project.is_some())).await;
    driver.key("escape", cx);
    driver.model(cx, |model, cx| model.show("report.tex", Some(0..0), cx));
    pause(cx, 300).await;
    find(driver, cx).await;
    complete(driver, cx).await;
}

/// ほかのアプリが文書を変えたときの読み直し。
async fn reload(driver: &Driver, folder: &Path, tex: bool, cx: &mut AsyncApp) {
    let root = folder.join("文書/main.tex");
    let file = folder.join("文書/report.tex");
    pause(cx, 400).await;
    driver.model(cx, |model, cx| model.open(&root, cx));
    driver.key("escape", cx);
    if tex {
        driver.build(cx).await;
    }
    let run = |cx: &mut AsyncApp| {
        driver.model(cx, |model, _| model.built.as_ref().map_or(0, |built| built.run))
    };
    let here = |cx: &mut AsyncApp| {
        driver.model(cx, |model, _| {
            let document = model.project.as_ref().unwrap().document(&model.current).unwrap();
            document.line(document.line_of(model.cursor)).to_owned()
        })
    };
    let notice = |cx: &mut AsyncApp| driver.model(cx, |model, _| model.notice.clone());
    let changed = Some("ほかのアプリがこの文書を変更しました".to_owned());
    driver.go("枚数が少ないときは", cx);
    pause(cx, 300).await;
    let (first, line) = (run(cx), here(cx));
    let old = std::fs::read_to_string(&file).unwrap();
    let new = old.replace("\\section{目的}\n", "\\section{目的}\n外で足した文．\n\n");
    std::fs::write(&file, &new).unwrap();
    until("外での変更を読み直す", 20, cx, |cx| driver.text("report.tex", cx) == new).await;
    pause(cx, 300).await;
    assert_eq!(here(cx), line, "カーソルの行が動いた");
    assert_eq!(notice(cx), None);
    if tex {
        until("PDF も更新される", 60, cx, |cx| {
            run(cx) > first
                && driver.model(cx, |model, _| !model.is_building() && !model.is_stale())
        })
        .await;
    }
    driver.shot("20a-reloaded", cx).await;
    // 読み直した後も、続けて入力できる。
    driver.key("a", cx);
    let typed = driver.text("report.tex", cx);
    assert_eq!(typed.len(), new.len() + 1);
    assert!(here(cx).contains('a'), "別の行に入った");

    // 保存していない変更があれば、知らせるだけで、どちらも変えない。
    std::fs::write(&file, &old).unwrap();
    until("外での変更を知らせる", 20, cx, |cx| notice(cx) == changed).await;
    driver.shot("20b-outside", cx).await;
    assert_eq!(driver.text("report.tex", cx), typed);
    driver.key("ctrl-s", cx);
    pause(cx, 300).await;
    assert_eq!(std::fs::read_to_string(&file).unwrap(), old, "外の変更を上書きした");
    // 閉じた知らせは、同じ変更では出さない。
    driver.model(cx, |model, _| model.notice = None);
    pause(cx, 5000).await;
    assert_eq!(notice(cx), None);
    // 自分の変更を取り消せば、読み直す。
    driver.model(cx, |model, cx| model.undo(false, cx));
    until("取り消した後に読み直す", 20, cx, |cx| driver.text("report.tex", cx) == old).await;
    // 読み直す前にも戻せる。
    driver.model(cx, |model, cx| model.undo(false, cx));
    assert_eq!(driver.text("report.tex", cx), new);
}

async fn find(driver: &Driver, cx: &mut AsyncApp) {
    let before = (driver.text("report.tex", cx), driver.text("main.tex", cx));
    let state = |cx: &mut AsyncApp| driver.with(cx, |root, _, cx| root.find_state(cx));
    driver.with(cx, |root, window, cx| root.focus_source(window, cx));
    driver.key("ctrl-f", cx);
    pause(cx, 100).await;
    assert!(state(cx).0, "検索の帯が出ない");
    let count = driver
        .with(cx, |root, window, cx| root.fill_find(("正解率", ""), (false, false), 0, window, cx));
    assert_eq!(count, 3);
    pause(cx, 100).await;
    assert_eq!(state(cx).1, Some(0));
    driver.key("f3", cx);
    assert_eq!(state(cx).1, Some(1));
    driver.key("shift-f3", cx);
    driver.key("shift-f3", cx);
    assert_eq!(state(cx).1, Some(2), "先頭の前で、最後へ回らない");
    driver.shot("30-find", cx).await;
    driver.key("escape", cx);
    pause(cx, 60).await;
    assert!(!state(cx).0, "Esc で帯が閉じない");

    // 1つだけの置換は、すぐに変わる。
    driver.key("ctrl-r", cx);
    pause(cx, 60).await;
    driver.with(cx, |root, window, cx| {
        root.fill_find(("正解率", "精度"), (false, false), 0, window, cx);
    });
    pause(cx, 60).await;
    driver.with(cx, |root, _, cx| root.replace_match(cx));
    assert_eq!(driver.text("report.tex", cx).matches("精度").count(), 1);
    driver.model(cx, |model, cx| model.undo(false, cx));
    assert_eq!(driver.text("report.tex", cx), before.0);

    // 書き方の誤りは、帯に出す。
    driver.with(cx, |root, window, cx| {
        assert_eq!(root.fill_find(("(", ""), (false, true), 0, window, cx), 0);
    });
    pause(cx, 60).await;
    assert!(state(cx).2.is_some(), "正規表現の誤りを出さない");
    driver.shot("31-find-error", cx).await;

    // 文書全体。確認してから変え、1回で戻る。
    driver.with(cx, |root, window, cx| {
        let count = root.fill_find(("(a4)paper|正解率", "<$1>"), (false, true), 2, window, cx);
        assert_eq!(count, 4);
        root.replace_all(cx);
        assert_eq!(root.screen(), "changes", "{:?}", root.find_state(cx));
    });
    assert_eq!(driver.text("report.tex", cx), before.0, "確認の前に変わった");
    driver.shot("32-replace-all", cx).await;
    driver.accept(cx);
    assert_eq!(driver.text("report.tex", cx).matches("<>").count(), 3);
    assert!(driver.text("main.tex", cx).contains("[<a4>,lualatex"));
    driver.model(cx, |model, cx| model.undo(false, cx));
    assert_eq!((driver.text("report.tex", cx), driver.text("main.tex", cx)), before);

    // 狭い窓でも、帯が収まる。
    let resize = |width: f32, height: f32, cx: &mut AsyncApp| {
        driver.with(cx, |_, window, _| window.resize(gpui::size(gpui::px(width), gpui::px(height))))
    };
    resize(820., 480., cx);
    pause(cx, 300).await;
    driver.shot("33-find-820", cx).await;
    resize(1280., 800., cx);
    pause(cx, 300).await;
    driver.key("escape", cx);
    driver.key("ctrl-shift-f", cx);
    pause(cx, 60).await;
    assert_eq!(driver.screen(cx), "search");
    driver.key("escape", cx);
    driver.model(cx, |model, cx| model.show("report.tex", Some(0..0), cx));
    driver.with(cx, |root, window, cx| root.focus_source(window, cx));
    pause(cx, 100).await;
}

/// フローチャートの画面。キーボードだけで書いて加え、読み直して直し、はみ出しを直す。
async fn flow(driver: &Driver, folder: &Path, tex: bool, cx: &mut AsyncApp) {
    let root = folder.join("文書/main.tex");
    driver.model(cx, |model, cx| {
        model.open(&root, cx);
        model.change_settings(cx, |settings| settings.live = false);
    });
    until("文書が開く", 10, cx, |cx| driver.model(cx, |model, _| model.project.is_some())).await;
    driver.key("escape", cx);
    driver.model(cx, |model, cx| model.show("report.tex", Some(0..0), cx));
    pause(cx, 300).await;
    let before = driver.text("report.tex", cx);
    let press = async |keys: &'static str, cx: &mut AsyncApp| {
        for key in keys.split(' ') {
            driver.key(key, cx);
            pause(cx, 20).await;
        }
        pause(cx, 100).await;
    };
    let open = async |cx: &mut AsyncApp| {
        driver.with(cx, |root, window, cx| root.show_form(Task::Flow, window, cx));
        pause(cx, 400).await;
    };
    let texts = |cx: &mut AsyncApp| -> Vec<String> {
        driver.with(cx, |root, _, cx| {
            let chart = root.chart().expect("フローの画面が出ていない");
            chart.read(cx).flow().steps.iter().map(|step| step.text.clone()).collect()
        })
    };
    let resize = |width: f32, height: f32, cx: &mut AsyncApp| {
        driver.with(cx, |_, window, _| window.resize(gpui::size(gpui::px(width), gpui::px(height))))
    };

    driver.go("\\section{考察}", cx);
    open(cx).await;
    driver.shot("50-flow", cx).await;
    // 「処理」の行から始まる。判断と、「いいえ」側の手順を足す。
    press("enter x > 0 alt-3", cx).await;
    assert_eq!(texts(cx), ["開始", "処理", "x>0", "終了"]);
    press("enter n o alt-right", cx).await;
    press("enter alt-left y e s", cx).await;
    assert_eq!(texts(cx), ["開始", "処理", "x>0", "no", "yes", "終了"]);
    press("up up", cx).await;
    driver.shot("51-flow-decision", cx).await;
    // 行き先が未定の判断があれば、加えずにそこへ移る。
    press("down down enter alt-3 a", cx).await;
    press("ctrl-enter", cx).await;
    assert_eq!(driver.screen(cx), "flow");
    assert!(driver.with(cx, |root, _, _| root.message().is_some()), "未定を知らせない");
    driver.shot("52-flow-unset", cx).await;
    // 「処理」へ戻す。
    press("up up up up enter", cx).await;
    assert!(driver.with(cx, |root, _, _| root.message().is_none()), "知らせが残る");
    driver.with(cx, |root, _, cx| {
        let chart = root.chart().unwrap();
        let flow = chart.read(cx).flow().clone();
        assert!(flow.troubles().is_empty(), "{:?}", flow.troubles());
        assert_eq!(flow.target(5, 1), Some(1));
        assert_eq!((flow.target(2, 0), flow.target(2, 1)), (Some(4), Some(3)));
    });
    driver.shot("53-flow-loop", cx).await;
    driver.with(cx, |root, _, cx| root.widen(true, cx));
    driver.shot("54-flow-wide", cx).await;
    driver.with(cx, |root, _, cx| root.widen(false, cx));
    resize(820., 480., cx);
    pause(cx, 300).await;
    driver.shot("55-flow-820", cx).await;
    // 下の行へ移ると、そこまで送られる。
    press("tab tab tab", cx).await;
    driver.shot("55b-flow-820-end", cx).await;
    resize(1280., 800., cx);
    pause(cx, 300).await;
    press("tab f l o w", cx).await;
    press("ctrl-enter", cx).await;
    assert_eq!(
        driver.screen(cx),
        "changes",
        "{:?}",
        driver.with(cx, |root, _, _| { root.message().map(str::to_owned) })
    );
    driver.shot("56-flow-changes", cx).await;
    press("ctrl-enter", cx).await;
    let after = driver.text("report.tex", cx);
    assert!(after.contains("\\begin{tikzpicture}") && after.contains("{x$>$0}"), "{after}");
    assert!(driver.text("main.tex", cx).contains("\\usetikzlibrary"));

    // 開き直して、長くする。はみ出しと直し方が出て、選ぶと収まる。
    driver.go("{yes}", cx);
    open(cx).await;
    assert_eq!(texts(cx), ["開始", "処理", "x>0", "no", "yes", "a", "終了"]);
    driver.with(cx, |root, _, cx| {
        root.confirm_flow(cx);
        assert_eq!(root.message(), Some("変えるところはありません"));
    });
    for _ in 0..12 {
        press("enter b", cx).await;
    }
    if tex {
        until("本文の高さを測る", 60, cx, |cx| {
            driver.with(cx, |root, _, cx| root.chart().unwrap().read(cx).is_measured())
        })
        .await;
    }
    let remedies = driver.with(cx, |root, _, cx| root.chart().unwrap().read(cx).remedies());
    println!("直し方：{remedies:?}");
    driver.shot("57-flow-tall", cx).await;
    driver.with(cx, |root, _, cx| {
        root.chart().unwrap().update(cx, |chart, cx| chart.use_remedy("2つの図に分ける", cx));
    });
    assert!(driver.with(cx, |root, _, cx| root.chart().unwrap().read(cx).remedies()).is_empty());
    driver.shot("58-flow-split", cx).await;
    press("ctrl-enter ctrl-enter", cx).await;
    assert!(driver.text("report.tex", cx).contains("\\caption{flow（続き）}\\label{fig:flow-2}"));
    assert!(
        driver.text("report.tex", cx).ends_with(&before[before.find("\\section{考察}").unwrap()..])
    );
    if tex {
        driver.build(cx).await;
        let found = driver.model(cx, |model, _| model.problems());
        assert!(!found.iter().any(|d| d.rule == "tall-figure"), "{found:?}");
        driver.shot("59-flow-built", cx).await;
    }

    // 手で変えた図は、開かずに理由を出す。
    driver.go("minimum size=8mm", cx);
    driver.model(cx, |model, cx| {
        let at = model.cursor;
        model.edit(Edit::insert(at, "fill=red, "), false, cx);
    });
    pause(cx, 200).await;
    let count = driver.with(cx, |root, _, _| root.screens().len());
    open(cx).await;
    assert_eq!(driver.with(cx, |root, _, _| root.screens().len()), count);
    assert!(driver.model(cx, |model, _| model.notice.clone()).unwrap().contains("手で"));
}

/// 数式の画面。キーボードだけで組み立て、直し、組んだ見た目を出す。
async fn math(driver: &Driver, folder: &Path, tex: bool, cx: &mut AsyncApp) {
    let root = folder.join("文書/main.tex");
    driver.model(cx, |model, cx| {
        model.open(&root, cx);
        model.change_settings(cx, |settings| settings.live = false);
    });
    until("文書が開く", 10, cx, |cx| driver.model(cx, |model, _| model.project.is_some())).await;
    driver.key("escape", cx);
    driver.model(cx, |model, cx| model.show("report.tex", Some(0..0), cx));
    pause(cx, 300).await;
    let before = (driver.text("report.tex", cx), driver.text("main.tex", cx));
    let press = async |keys: &'static str, cx: &mut AsyncApp| {
        for key in keys.split(' ') {
            driver.key(key, cx);
            pause(cx, 20).await;
        }
        pause(cx, 100).await;
    };
    let open = |cx: &mut AsyncApp| {
        driver.with(cx, |root, window, cx| root.show_form(Task::Formula, window, cx));
    };
    let written = |cx: &mut AsyncApp| {
        driver.with(cx, |root, _, cx| {
            let board = root.board().expect("数式の画面が出ていない");
            board.read(cx).source_text(cx)
        })
    };
    let drawn = async |cx: &mut AsyncApp| {
        until("数式が組める", 60, cx, |cx| {
            driver.with(cx, |root, _, cx| root.board().unwrap().read(cx).is_drawn())
        })
        .await;
    };
    let resize = |width: f32, height: f32, cx: &mut AsyncApp| {
        driver.with(cx, |_, window, _| window.resize(gpui::size(gpui::px(width), gpui::px(height))))
    };

    // 記号は名前で探す。空の枠があれば、確認へ進まずにそこへ移る。
    driver.go("前処理を", cx);
    open(cx);
    pause(cx, 200).await;
    press("y =", cx).await;
    press("\\ f r a c enter", cx).await;
    assert!(written(cx).contains("\\frac"), "{}", written(cx));
    press("1 enter", cx).await;
    assert_eq!(driver.screen(cx), "formula");
    assert!(driver.with(cx, |root, _, _| root.message().is_some()), "空の枠を知らせない");
    driver.shot("40-formula-empty", cx).await;
    press("n tab \\ s u m enter", cx).await;
    driver.shot("41-formula", cx).await;
    println!("組み立てた式：{}", written(cx));
    press("i = 1 tab n", cx).await;
    assert!(written(cx).contains("\\sum_{i=1}^{n}"), "{}", written(cx));
    assert!(driver.with(cx, |root, _, _| root.message().is_none()), "知らせが残る");
    press("ctrl-z ctrl-y", cx).await;
    if tex {
        drawn(cx).await;
        driver.shot("42-formula-drawn", cx).await;
    }
    for group in 1..8 {
        driver.with(cx, |root, _, cx| {
            root.board().unwrap().update(cx, |board, cx| board.show_group(group, cx));
        });
        driver.shot(&format!("43-formula-group{group}"), cx).await;
    }
    resize(820., 480., cx);
    pause(cx, 300).await;
    driver.shot("44-formula-820", cx).await;
    resize(1280., 800., cx);
    pause(cx, 300).await;
    driver.key("escape", cx);
    assert_eq!(driver.text("report.tex", cx), before.0, "閉じただけで変わった");

    // あるものを開いて閉じても、ソースは変わらない。直した所だけが変わる。
    let source = concat!(
        "\\begin{align}\n  a  &= \\frac{ 1 }{x_i^2} % 注\n  \\\\\n",
        "  b &= \\unknown{q} \\left( \\sqrt[3]{c} \\right)\n\\end{align}\n",
    );
    driver.model(cx, |model, cx| {
        model.show("report.tex", Some(0..0), cx);
        model.edit(Edit::insert(0, source), false, cx);
    });
    pause(cx, 200).await;
    driver.go("\\unknown", cx);
    pause(cx, 100).await;
    open(cx);
    pause(cx, 200).await;
    assert_eq!(written(cx), source.trim_end());
    driver.shot("45-formula-edit", cx).await;
    driver.with(cx, |root, _, cx| {
        root.confirm_formula(cx);
        assert_eq!(root.message(), Some("変えるところはありません"));
    });
    press("ctrl-end + d", cx).await;
    println!("直した式：{}", written(cx));
    driver.with(cx, |root, _, cx| {
        root.confirm_formula(cx);
        assert_eq!(root.screen(), "changes", "{:?}", root.message());
    });
    driver.shot("46-formula-changes", cx).await;
    driver.accept(cx);
    let after = driver.text("report.tex", cx);
    assert!(after.contains("a  &= \\frac{ 1 }{x_i^2} % 注\n") && after.contains("\\unknown{q}"));
    assert!(after.ends_with(&before.0), "{after}");
    println!("足したパッケージ：{}", driver.text("main.tex", cx) != before.1);
}

async fn complete(driver: &Driver, cx: &mut AsyncApp) {
    let before = driver.text("report.tex", cx);
    let shown = |cx: &mut AsyncApp| driver.with(cx, |root, _, cx| root.candidates(cx));
    let press = async |keys: &'static str, cx: &mut AsyncApp| {
        for key in keys.split(' ') {
            driver.key(key, cx);
        }
        pause(cx, 200).await;
    };
    // `before` の先頭に入れた文字。
    let typed = |cx: &mut AsyncApp| {
        let text = driver.text("report.tex", cx);
        text.strip_suffix(before.as_str()).expect("後ろが変わった").to_owned()
    };
    press("\\", cx).await;
    assert_eq!(shown(cx), None);
    press("s e c", cx).await;
    let (names, chosen) = shown(cx).expect("候補が出ない");
    assert_eq!((&*names[0], chosen), ("section", 0));
    driver.shot("34-complete", cx).await;
    press("down up", cx).await;
    // 打った直後の Enter でも、最後の文字まで見て選ぶ。
    press("t enter", cx).await;
    assert_eq!(typed(cx), "\\section{}");
    press("a tab", cx).await;
    assert_eq!(driver.model(cx, |model, _| model.cursor), "\\section{a}".len());
    // 確定は1回で戻る。
    press("ctrl-z ctrl-z", cx).await;
    assert_eq!(typed(cx), "\\sect");
    press("escape", cx).await;
    assert_eq!(shown(cx), None);
    press("ctrl-z", cx).await;
    assert_eq!(typed(cx), "");

    // 参照。名前の候補が続けて出て、選ぶと括弧の外へ出る。
    press("\\ r e f tab", cx).await;
    let (names, _) = shown(cx).expect("ラベルの候補が出ない");
    assert!(names.contains(&"fig:sample".into()), "{names:?}");
    driver.shot("35-complete-label", cx).await;
    press("f i g enter", cx).await;
    assert_eq!(typed(cx), "\\ref{fig:sample}");
    assert_eq!(driver.model(cx, |model, _| model.cursor), "\\ref{fig:sample}".len());

    // 環境。終わりも入り、全部打ってあれば Enter は改行。
    press("enter \\ b e g i n tab", cx).await;
    press("i t e m enter", cx).await;
    assert_eq!(typed(cx), "\\ref{fig:sample}\n\\begin{itemize}\n  \\item \n\\end{itemize}");
    press("\\ t o d a y enter", cx).await;
    assert!(typed(cx).contains("\\item \\today\n"), "{}", typed(cx));

    // 自動で出さない設定でも、キーでは出る。
    driver.model(cx, |model, cx| model.change_settings(cx, |s| s.complete = false));
    press("\\ t e x t", cx).await;
    assert_eq!(shown(cx), None);
    press("ctrl-space", cx).await;
    assert!(shown(cx).is_some());
    let resize = |width: f32, height: f32, cx: &mut AsyncApp| {
        driver.with(cx, |_, window, _| window.resize(gpui::size(gpui::px(width), gpui::px(height))))
    };
    resize(820., 480., cx);
    pause(cx, 300).await;
    press("ctrl-space", cx).await;
    driver.shot("36-complete-820", cx).await;
    resize(1280., 800., cx);
    driver.model(cx, |model, cx| model.change_settings(cx, |s| s.complete = true));
    let text = driver.text("report.tex", cx);
    let all = Edit::new(0..text.len(), before);
    driver.model(cx, |model, cx| model.edit(all, false, cx));
}

const PARTS: [&str; 11] =
    ["main", "new", "image", "input", "math", "flow", "live", "export", "fix", "kits", "reload"];

fn main() {
    let part = std::env::var("TE_PART").unwrap_or_default();
    if part.is_empty() && std::env::var_os("TE_MEASURE").is_none() {
        let program = std::env::current_exe().unwrap();
        let running = PARTS.map(|part| {
            let mark = std::env::temp_dir().join(format!("te-ui-{}-{part}", std::process::id()));
            let mut command = Command::new(&program);
            let child = command.env("TE_PART", part).env("TE_DONE", &mark).spawn().unwrap();
            (part, child, mark)
        });
        let results = running.map(|(part, mut child, mark)| {
            // 途中で消えても終了コードが 0 のことがあるので、最後まで進んだ印も確かめる。
            let good = child.wait().unwrap().success();
            (part, std::fs::remove_file(mark).is_ok() && good)
        });
        assert!(results.iter().all(|(_, good)| *good), "{results:?}");
        return;
    }
    let folder = std::env::temp_dir().join(format!("te-ui-{}", std::process::id()));
    copy(&fixture(), &folder.join("文書"));
    copy(&fixture(), &folder.join("配布"));
    let data = folder.join("設定");
    std::fs::create_dir_all(&data).unwrap();
    let paths = Paths {
        settings: data.join("settings.toml"),
        log: data.join("error.log"),
        templates: data.join("templates"),
    };
    std::fs::write(
        &paths.settings,
        "theme = \"light\"\nwindow = [40.0, 30.0, 1440.0, 900.0]\nview = \"search\"\nkind = 2\n",
    )
    .unwrap();
    let hook = std::panic::take_hook();
    let shown = folder.clone();
    // 画面の処理の中で失敗しても、窓を残さず、失敗として終わる。
    std::panic::set_hook(Box::new(move |info| {
        hook(info);
        let _ = std::fs::remove_dir_all(&shown);
        std::process::exit(1);
    }));
    let tex = !Toolchain::detect(None).is_empty();
    if !tex {
        println!("TeX がないため、PDF に関わる確認を飛ばす");
    }
    let name = part.clone();
    gpui_platform::application().run(move |cx| {
        let model = tex_editor::init(paths, cx);
        views::open(model.clone(), cx);
        cx.spawn(async move |cx| {
            until("窓が開く", 10, cx, |cx| cx.update(|cx| !cx.windows().is_empty())).await;
            let window = cx.update(|cx| cx.windows()[0]);
            let root = window.downcast::<Root>().expect("別の窓");
            let driver = Driver { root, model };
            let start = Instant::now();
            if std::env::var_os("TE_MEASURE").is_some() {
                measure(&driver, &folder, cx).await;
            } else if part == "main" {
                scenario(&driver, &folder, tex, cx).await;
            } else if part == "new" {
                new(&driver, &folder, tex, cx).await;
            } else if part == "image" {
                image(&driver, &folder, tex, cx).await;
            } else if part == "input" {
                input(&driver, &folder, cx).await;
            } else if part == "reload" {
                reload(&driver, &folder, tex, cx).await;
            } else if part == "flow" {
                flow(&driver, &folder, tex, cx).await;
            } else if part == "math" {
                math(&driver, &folder, tex, cx).await;
            } else if tex {
                pdf(&driver, &folder, &part, cx).await;
            }
            println!("通し確認 {part}：成功（{:.1} 秒）", start.elapsed().as_secs_f32());
            let _ = std::fs::remove_dir_all(&folder);
            if let Some(mark) = std::env::var_os("TE_DONE") {
                std::fs::write(mark, "").unwrap();
            }
            std::process::exit(0);
        })
        .detach();
    });
    // 最後まで進めば、上で終わっている。
    eprintln!("通し確認 {name}：途中で窓が閉じた");
    std::process::exit(1);
}
