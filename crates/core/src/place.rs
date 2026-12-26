//! 利用者の設定とテンプレートの置き場所、外部プログラムの許可。画面と `texed` が同じものを見る。

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::rules::{Action, Facts, Profile, Punctuation};
use crate::template::Package;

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

    /// 利用者の置き場所を先に、同梱のものを後に見る。
    pub fn template_folders(&self) -> Vec<PathBuf> {
        let mut folders = vec![self.templates.clone()];
        if let Some(folder) =
            std::env::current_exe().ok().and_then(|exe| Some(exe.parent()?.to_owned()))
        {
            folders.push(folder.join("templates"));
        }
        // 開発中は、ソースの中のものを使う。
        #[cfg(debug_assertions)]
        folders.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../templates"));
        folders
    }
}

/// 利用者の設定のうち、組むときに要るもの。読むだけで、書き換えない。
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Machine {
    /// TeX のあるフォルダ。なければ自動で探す。
    pub tex: Option<PathBuf>,
    /// 外部プログラムの実行を許した、文書とテンプレートの組。
    pub programs: BTreeSet<String>,
}

impl Machine {
    pub fn load(paths: &Paths) -> Self {
        let text = std::fs::read_to_string(&paths.settings).unwrap_or_default();
        toml::from_str(&text).unwrap_or_default()
    }

    pub fn allows(&self, folder: &Path, package: Option<&Package>) -> bool {
        self.programs.contains(&permission_key(folder, package))
    }
}

/// 外部プログラムの許可を結び付ける名前。もらった文書が自分に許可を出せないように、
/// 文書のフォルダには置かず、利用者の設定に置く。
pub fn permission_key(folder: &Path, package: Option<&Package>) -> String {
    format!("{}|{}", folder.to_string_lossy(), package.map(Package::key).unwrap_or_default())
}

/// 文書の句読点の形。テンプレートの決まりを、文書の設定より優先する。
pub fn punctuation(profile: &Profile, facts: &Facts, chosen: Option<&str>) -> Option<Punctuation> {
    let ruled = profile.punctuation(facts).and_then(|(style, _)| style);
    ruled.or_else(|| Punctuation::parse(chosen?))
}

/// URL を書く命令と、要るパッケージ。
pub fn url_command(profile: &Profile, facts: &Facts) -> (String, Option<String>) {
    let ruled = profile.active(facts).find_map(|rule| match &rule.action {
        Action::Url { command, package } => Some((command.clone(), package.clone())),
        _ => None,
    });
    ruled.unwrap_or(("url".to_owned(), Some("url".to_owned())))
}

/// 引用に使う命令。
pub fn cite_command(profile: &Profile, facts: &Facts) -> String {
    let ruled = profile.active(facts).find_map(|rule| match &rule.action {
        Action::Reference { command, .. } if command.contains("cite") => Some(command.clone()),
        _ => None,
    });
    ruled.unwrap_or_else(|| "cite".to_owned())
}

/// コードの載せ方と、外のファイルから読み込んでよいか。
pub fn code_backend(profile: &Profile, facts: &Facts) -> (crate::rules::CodeBackend, bool) {
    use crate::rules::CodeBackend::Listings;
    let ruled = profile.active(facts).find_map(|rule| match &rule.action {
        Action::Code { backends, external, .. } => {
            Some((*backends.first().unwrap_or(&Listings), *external))
        }
        _ => None,
    });
    ruled.unwrap_or((Listings, true))
}
