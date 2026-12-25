//! 画面（GPUI）。`main.rs` と通し確認から使う。

pub mod build;
pub mod editor;
pub mod glass;
pub mod input;
pub mod logger;
pub mod model;
pub mod pdf;
pub mod preview;
pub mod progress;
pub mod settings;
pub mod system;
pub mod theme;
pub mod typeset;
pub mod views;
pub mod widgets;
pub mod wrap;

use std::path::PathBuf;

use gpui::App;

/// 状態とキー操作を用意する。窓はまだ開かない。
pub fn init(paths: settings::Paths, cx: &mut App) -> gpui::Entity<model::Model> {
    cx.set_reduce_motion(!system::animations_enabled());
    input::bind_keys(cx);
    editor::bind_keys(cx);
    views::bind_keys(cx);
    model::Model::new(paths, cx)
}

/// アプリを始める。終わるまで戻らない。
pub fn run() {
    let paths = settings::Paths::from_env();
    logger::install(paths.log.clone());
    let chosen = std::env::args_os().nth(1).map(PathBuf::from);
    gpui_platform::application().run(move |cx| {
        let model = init(paths, cx);
        let last = model.read(cx).settings.last.clone();
        views::open(model.clone(), cx);
        model.update(cx, |model, cx| match (chosen, last) {
            (Some(path), _) => model.open(&path, cx),
            (None, Some(last)) if last.path.exists() => model.reopen(&last, cx),
            _ => {}
        });
    });
}
