//! 組んだ PDF を、利用者が選んだ場所に置く。

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::project::{DATA, digest, hex, write_whole};

/// 文書ごとに覚える、出力のしかた。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// なければ文書のフォルダ。
    pub folder: Option<PathBuf>,
    /// 拡張子のない名前。なければルート文書の名前。
    pub name: Option<String>,
    /// 途中のファイルを残さない。
    pub clean: bool,
    pub open_pdf: bool,
    pub open_folder: bool,
    /// 前に置いたファイルと、その中身。利用者のファイルを黙って上書きしないため。
    pub placed: BTreeMap<String, String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            folder: None,
            name: None,
            clean: true,
            open_pdf: true,
            open_folder: false,
            placed: BTreeMap::new(),
        }
    }
}

/// 入れられた名前を、拡張子のないファイル名にする。
pub fn file_name(text: &str) -> Result<String, &'static str> {
    let text = text.trim();
    let name = match text.len().checked_sub(4).and_then(|at| text.split_at_checked(at)) {
        Some((name, end)) if end.eq_ignore_ascii_case(".pdf") => name.trim_end(),
        _ => text,
    };
    if name.is_empty() {
        return Err("ファイル名を入れてください");
    }
    let bad = |c: char| c.is_control() || r#"\/:*?"<>|"#.contains(c);
    if name.contains(bad) || name.ends_with('.') || name.starts_with('.') || name.len() > 200 {
        return Err("このファイル名は使えません");
    }
    let first = name.split('.').next().unwrap_or(name).trim_end().to_ascii_uppercase();
    let device = |prefix: &str| {
        first.strip_prefix(prefix).is_some_and(|n| n.len() == 1 && n != "0" && n.is_ascii())
            && first.ends_with(|c: char| c.is_ascii_digit())
    };
    if ["CON", "PRN", "AUX", "NUL"].contains(&&*first) || device("COM") || device("LPT") {
        return Err("このファイル名は使えません");
    }
    Ok(name.to_owned())
}

/// 置くファイル。先頭が PDF。
fn targets(folder: &Path, name: &str, clean: bool) -> Vec<(&'static str, PathBuf)> {
    let rest: &[&str] = if clean { &[] } else { &["log", "aux", "synctex.gz"] };
    std::iter::once(&"pdf")
        .chain(rest)
        .map(|extension| (*extension, folder.join(format!("{name}.{extension}"))))
        .collect()
}

/// 前に置いたものではないファイルを、上書きすることになるか。
pub fn overwrites(settings: &Settings, folder: &Path, name: &str) -> bool {
    targets(folder, name, settings.clean).iter().any(|(_, path)| {
        path.exists()
            && !fs::read(path).is_ok_and(|bytes| {
                settings.placed.get(&*path.to_string_lossy()) == Some(&hex(&digest(&bytes)))
            })
    })
}

/// 組んだもの。途中のファイルを消した後でも置けるように、中身を持っておく。
#[derive(Clone, Debug)]
pub struct Made(Vec<(&'static str, Vec<u8>)>);

impl Made {
    /// `pdf` と、その隣にできたものを読む。
    pub fn read(pdf: &Path) -> io::Result<Self> {
        let mut files = vec![("pdf", fs::read(pdf)?)];
        for extension in ["log", "aux", "synctex.gz"] {
            if let Ok(bytes) = fs::read(pdf.with_extension(extension)) {
                files.push((extension, bytes));
            }
        }
        Ok(Self(files))
    }

    pub fn pdf(&self) -> &[u8] {
        &self.0[0].1
    }

    /// 置いて、PDF の場所を返す。置いたものは `settings` に覚える。
    pub fn place(&self, settings: &mut Settings, folder: &Path, name: &str) -> io::Result<PathBuf> {
        fs::create_dir_all(folder)?;
        let targets = targets(folder, name, settings.clean);
        for (extension, path) in &targets {
            let Some((_, bytes)) = self.0.iter().find(|(known, _)| known == extension) else {
                continue;
            };
            write_whole(path, bytes)?;
            settings.placed.insert(path.to_string_lossy().into_owned(), hex(&digest(bytes)));
        }
        Ok(targets[0].1.clone())
    }
}

/// 組むのに使ったフォルダを消す。`folder` はルート文書のあるフォルダ。
pub fn clear(folder: &Path) -> io::Result<()> {
    let build = folder.join(DATA).join("build");
    match fs::symlink_metadata(&build) {
        Ok(data) if data.is_dir() => fs::remove_dir_all(build),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::tests::Folder;

    #[test]
    fn names_become_safe() {
        assert_eq!(file_name(" 提出 1.PDF ").unwrap(), "提出 1");
        assert_eq!(file_name("report.v2").unwrap(), "report.v2");
        assert_eq!(file_name("com").unwrap(), "com");
        assert_eq!(file_name("あ").unwrap(), "あ");
        for bad in ["", ".pdf", "a/b", "a\\b", "..", "nul", "COM1", "lpt9.x", "a?", "C:x", "x."] {
            assert!(file_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn only_its_own_files_are_replaced() {
        let folder = Folder::new(&[("b/x.pdf", b"one"), ("b/x.log", b"log"), ("out/a.pdf", b"?")]);
        let made = Made::read(&folder.0.join("b/x.pdf")).unwrap();
        let out = folder.0.join("out");
        let mut settings = Settings::default();
        assert!(overwrites(&settings, &out, "a"));
        assert!(!overwrites(&settings, &out, "b"));
        assert_eq!(made.place(&mut settings, &out, "b").unwrap(), out.join("b.pdf"));
        assert!(!out.join("b.log").exists(), "途中のファイルを残した");
        assert!(!overwrites(&settings, &out, "b"), "自分で置いたもの");
        settings.clean = false;
        made.place(&mut settings, &out, "b").unwrap();
        assert_eq!(fs::read(out.join("b.log")).unwrap(), b"log");
        fs::write(out.join("b.pdf"), "利用者が変えた").unwrap();
        assert!(overwrites(&settings, &out, "b"));
    }
}
