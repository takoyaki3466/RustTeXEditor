//! 新しい文書のフォルダを作る。途中で失敗したら、作ったものだけを消す。

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use crate::project::{DATA, Settings};

/// 空の文書。すぐに書けて、LuaLaTeX で組める最小の形。
pub const BLANK: &str =
    "\\documentclass{ltjsarticle}\n\n\\begin{document}\n\n\n\n\\end{document}\n";
/// 空の文書の、書き始める所。
pub const BLANK_START: usize = "\\documentclass{ltjsarticle}\n\n\\begin{document}\n\n".len();
const BLANK_FILE: &str = "main.tex";

/// Windows でファイルとフォルダに使える名前か。
pub(crate) fn is_usable(name: &str) -> bool {
    let bad = |c: char| c.is_control() || r#"\/:*?"<>|"#.contains(c);
    if name.contains(bad) || name.ends_with('.') || name.starts_with('.') || name.len() > 200 {
        return false;
    }
    let first = name.split('.').next().unwrap_or(name).trim_end().to_ascii_uppercase();
    let device = |prefix: &str| {
        first.strip_prefix(prefix).is_some_and(|n| n.len() == 1 && n != "0" && n.is_ascii())
            && first.ends_with(|c: char| c.is_ascii_digit())
    };
    !(["CON", "PRN", "AUX", "NUL"].contains(&&*first) || device("COM") || device("LPT"))
}

/// 入れられた文字を、フォルダの名前にする。
pub fn folder_name(text: &str) -> Result<String, &'static str> {
    match text.trim() {
        "" => Err("名前を入れてください"),
        name if is_usable(name) => Ok(name.to_owned()),
        _ => Err("この名前は使えません"),
    }
}

/// その場所でまだ使われていない名前。使えない文字は「_」にする。
pub fn free_name(place: &Path, wanted: &str) -> String {
    let clean: String = wanted
        .chars()
        .map(|c| if c.is_control() || r#"\/:*?"<>|"#.contains(c) { '_' } else { c })
        .collect();
    let name = folder_name(&clean).unwrap_or_else(|_| "新しい文書".into());
    let is_free = |name: &String| fs::symlink_metadata(place.join(name)).is_err();
    if is_free(&name) {
        return name;
    }
    (2..1000).map(|number| format!("{name} {number}")).find(is_free).unwrap_or(name)
}

/// 空の文書を作り、開くファイルを返す。
pub fn blank(target: &Path) -> io::Result<PathBuf> {
    within(target, |made| {
        let path = target.join(BLANK_FILE);
        made.file(&path, &mut BLANK.as_bytes())?;
        made.settings(&Settings { root: Some(BLANK_FILE.into()), ..Settings::default() })?;
        Ok(path)
    })
}

/// 今回作ったもの。
pub(crate) struct Made<'a> {
    target: &'a Path,
    files: Vec<PathBuf>,
    folders: Vec<PathBuf>,
}

impl Made<'_> {
    fn folder(&mut self, path: &Path) -> io::Result<()> {
        if path.is_dir() {
            return Ok(());
        }
        if let Some(parent) = path.parent() {
            self.folder(parent)?;
        }
        fs::create_dir(path)?;
        self.folders.push(path.to_owned());
        Ok(())
    }

    /// 新しいファイルだけを作る。すでにあれば失敗する。
    pub(crate) fn file(&mut self, path: &Path, from: &mut dyn Read) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            self.folder(parent)?;
        }
        let mut file = File::create_new(path)?;
        self.files.push(path.to_owned());
        io::copy(from, &mut file)?;
        Ok(())
    }

    pub(crate) fn settings(&mut self, settings: &Settings) -> io::Result<()> {
        let text = toml::to_string(settings).map_err(io::Error::other)?;
        self.file(&self.target.join(DATA).join("project.toml"), &mut text.as_bytes())
    }

    /// 作った順と逆に消す。フォルダは、空のときだけ消える。
    fn undo(&self) {
        for path in self.files.iter().rev() {
            let _ = fs::remove_file(path);
        }
        for path in self.folders.iter().rev() {
            let _ = fs::remove_dir(path);
        }
    }
}

/// まだないか、空のフォルダの中に作る。失敗したら元に戻す。
pub(crate) fn within<T>(
    target: &Path,
    fill: impl FnOnce(&mut Made) -> io::Result<T>,
) -> io::Result<T> {
    match fs::read_dir(target).map(|mut entries| entries.next().is_none()) {
        Ok(true) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Ok(false) => return Err(io::Error::other("同じ名前のフォルダがあります")),
        Err(_) if target.is_file() => {
            return Err(io::Error::other("同じ名前のファイルがあります"));
        }
        Err(error) => return Err(error),
    }
    let mut made = Made { target, files: Vec::new(), folders: Vec::new() };
    let result = made.folder(target).and_then(|()| fill(&mut made));
    if result.is_err() {
        made.undo();
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine;
    use crate::project::Project;
    use crate::project::tests::Folder;

    #[test]
    fn blank_documents_open_ready_to_write() {
        let folder = Folder::new(&[("ほか.txt", b"x")]);
        let target = folder.0.join("レポート 1");
        let root = blank(&target).unwrap();
        assert_eq!(fs::read(&root).unwrap(), BLANK.as_bytes());
        assert_eq!(&BLANK[BLANK_START..], "\n\n\\end{document}\n");
        assert_eq!(engine::guess(BLANK), Some("lualatex"));
        let project = Project::open(&target).unwrap();
        assert_eq!(project.root(), Some("main.tex"));
        assert_eq!(project.settings.template, None);
    }

    #[test]
    fn existing_things_are_left_alone() {
        let folder = Folder::new(&[("a/main.tex", b"mine"), ("b", b"file")]);
        assert!(blank(&folder.0.join("a")).is_err());
        assert!(blank(&folder.0.join("b")).is_err());
        assert_eq!(fs::read(folder.0.join("a/main.tex")).unwrap(), b"mine");
        assert_eq!(fs::read_dir(folder.0.join("a")).unwrap().count(), 1);
        assert_eq!(fs::read(folder.0.join("b")).unwrap(), b"file");
        // 空のフォルダには作れる。
        fs::create_dir(folder.0.join("c")).unwrap();
        assert!(blank(&folder.0.join("c")).is_ok());
    }

    #[test]
    fn failures_remove_only_what_was_made() {
        let folder = Folder::new(&[("empty/x", b"")]);
        let empty = folder.0.join("empty");
        fs::remove_file(empty.join("x")).unwrap();
        for target in [empty.clone(), folder.0.join("new")] {
            let result: io::Result<()> = within(&target, |made| {
                made.file(&target.join("図/a.png"), &mut &b"a"[..])?;
                // 途中で、ほかのプログラムが置いたもの。
                if target == empty {
                    fs::write(target.join("other.txt"), "other")?;
                }
                made.file(&target.join("図/a.png"), &mut &b"b"[..])
            });
            assert!(result.is_err());
        }
        assert!(!folder.0.join("new").exists());
        assert!(!empty.join("図").exists());
        assert_eq!(fs::read(empty.join("other.txt")).unwrap(), b"other");
    }

    #[test]
    fn names_are_checked_and_numbered() {
        assert_eq!(folder_name(" レポート 1 "), Ok("レポート 1".into()));
        assert_eq!(folder_name("  "), Err("名前を入れてください"));
        for bad in ["a/b", "..", "nul", "COM1.x", "a:", "a.", ".texeditor"] {
            assert_eq!(folder_name(bad), Err("この名前は使えません"), "{bad}");
        }
        let folder = Folder::new(&[("実験/x", b""), ("実験 2/x", b"")]);
        assert_eq!(free_name(&folder.0, "実験"), "実験 3");
        assert_eq!(free_name(&folder.0, "a/b"), "a_b");
        assert_eq!(free_name(&folder.0, ""), "新しい文書");
    }
}
