//! 選んだフォルダに、新しい文書を置く。途中で失敗したら、作ったものだけを消す。

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use crate::project::{DATA, Settings, slashes};

/// 空の文書。すぐに書けて、LuaLaTeX で組める最小の形。
pub const BLANK: &str =
    "\\documentclass{ltjsarticle}\n\n\\begin{document}\n\n\n\n\\end{document}\n";
/// 空の文書の、書き始める所。
pub const BLANK_START: usize = "\\documentclass{ltjsarticle}\n\n\\begin{document}\n\n".len();
const BLANK_FILE: &str = "main.tex";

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
        let mut file = File::create_new(path).map_err(|error| {
            if error.kind() != io::ErrorKind::AlreadyExists {
                return error;
            }
            let name = path.strip_prefix(self.target).map(slashes).unwrap_or_default();
            io::Error::other(if name.starts_with(DATA) {
                "このフォルダには、すでに文書があります".to_owned()
            } else {
                format!("このフォルダには、すでに「{name}」があります")
            })
        })?;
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

/// フォルダの中に作る。同じ名前のファイルがあるなど、途中で失敗したら元に戻す。
pub(crate) fn within<T>(
    target: &Path,
    fill: impl FnOnce(&mut Made) -> io::Result<T>,
) -> io::Result<T> {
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
        let folder = Folder::new(&[
            ("a/main.tex", b"mine"),
            ("b", b"file"),
            ("c/data.csv", b"1"),
            ("d/.texeditor/project.toml", b""),
        ]);
        let message = |name: &str| blank(&folder.0.join(name)).unwrap_err().to_string();
        assert_eq!(message("a"), "このフォルダには、すでに「main.tex」があります");
        assert_eq!(message("d"), "このフォルダには、すでに文書があります");
        assert!(blank(&folder.0.join("b")).is_err());
        assert_eq!(fs::read(folder.0.join("a/main.tex")).unwrap(), b"mine");
        assert_eq!(fs::read_dir(folder.0.join("a")).unwrap().count(), 1);
        assert_eq!(fs::read(folder.0.join("b")).unwrap(), b"file");
        assert!(!folder.0.join("d/main.tex").exists(), "作りかけが残った");
        // ほかのファイルがあっても、名前が重ならなければ置ける。
        assert_eq!(blank(&folder.0.join("c")).unwrap(), folder.0.join("c/main.tex"));
        assert_eq!(fs::read(folder.0.join("c/data.csv")).unwrap(), b"1");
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
}
