//! 利用者の設定。`%APPDATA%\RustTexEditor\settings.toml` に置く。

use std::collections::BTreeSet;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub theme: ThemeMode,
    /// ガラスの量（0〜100）。
    pub glass: u8,
    pub font_size: f32,
    /// TeX のあるフォルダ。なければ自動で探す。
    pub tex: Option<PathBuf>,
    /// 入力に合わせて PDF を更新する。
    pub live: bool,
    /// 外部プログラムの実行を許した、文書とテンプレートの組。
    pub programs: BTreeSet<String>,
    /// 入力する句読点を、文書の形に置き換える。
    pub convert_typed: bool,
    pub window: Option<(f32, f32, f32, f32)>,
    /// 最後に開いた文書と、その中のファイル・位置。
    pub last: Option<Last>,
    /// 最後に新しい文書を作った場所。
    pub place: Option<PathBuf>,
    /// 右側に出していた画面と、検索で選んでいた種類。
    pub view: String,
    pub kind: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Last {
    pub path: PathBuf,
    pub file: String,
    pub cursor: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: ThemeMode::System,
            glass: 30,
            font_size: 14.,
            tex: None,
            live: true,
            programs: BTreeSet::new(),
            convert_typed: false,
            window: None,
            last: None,
            place: None,
            view: String::new(),
            kind: 0,
        }
    }
}

impl Settings {
    /// 手で書き換えられた値を、使える範囲に収める。
    fn cleaned(mut self) -> Self {
        self.glass = self.glass.min(100);
        self.font_size =
            if self.font_size.is_finite() { self.font_size.clamp(10., 28.) } else { 14. };
        self.window = self.window.filter(|(x, y, width, height)| {
            [x, y, width, height].iter().all(|value| value.is_finite() && value.abs() < 1e5)
                && *width >= 400.
                && *height >= 300.
        });
        self
    }
}

#[derive(Clone, Debug)]
pub struct Paths {
    pub settings: PathBuf,
    pub log: PathBuf,
    /// 利用者が取り込んだテンプレート。
    pub templates: PathBuf,
}

impl Paths {
    /// `TEXEDITOR_DATA` は、試験で本物の設定に触れないためのもの。
    pub fn from_env() -> Self {
        let folder = std::env::var_os("TEXEDITOR_DATA").map(PathBuf::from).unwrap_or_else(|| {
            std::env::var_os("APPDATA")
                .map_or_else(std::env::temp_dir, PathBuf::from)
                .join("RustTexEditor")
        });
        Self {
            settings: folder.join("settings.toml"),
            log: folder.join("error.log"),
            templates: folder.join("templates"),
        }
    }

    pub fn load(&self) -> Settings {
        let Ok(text) = std::fs::read_to_string(&self.settings) else { return Settings::default() };
        match toml::from_str::<Settings>(&text) {
            Ok(settings) => settings.cleaned(),
            Err(error) => {
                log::error!("設定を読めないため、初期値を使う: {error}");
                Settings::default()
            }
        }
    }

    pub fn save(&self, settings: &Settings) {
        let result = toml::to_string(settings).map_err(std::io::Error::other).and_then(|text| {
            if let Some(folder) = self.settings.parent() {
                std::fs::create_dir_all(folder)?;
            }
            te_core::project::write_whole(&self.settings, text.as_bytes())
        });
        if let Err(error) = result {
            log::error!("設定を保存できない: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_cleans() {
        let folder = std::env::temp_dir().join(format!("te-settings-{}", std::process::id()));
        let paths = Paths {
            settings: folder.join("settings.toml"),
            log: folder.join("error.log"),
            templates: folder.join("templates"),
        };
        assert_eq!(paths.load(), Settings::default());
        let settings = Settings { glass: 55, theme: ThemeMode::Dark, ..Settings::default() };
        paths.save(&settings);
        assert_eq!(paths.load(), settings);
        std::fs::write(
            &paths.settings,
            "glass = 200\nfont_size = nan\nwindow = [0.0, 0.0, 1.0, 1.0]",
        )
        .unwrap();
        assert_eq!(paths.load(), Settings { glass: 100, ..Settings::default() });
        std::fs::write(&paths.settings, "壊れた").unwrap();
        assert_eq!(paths.load(), Settings::default());
        std::fs::remove_dir_all(folder).unwrap();
    }
}
