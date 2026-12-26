//! 入力に合わせて組むための、文書フォルダの写し。元のファイルには触れない。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use sha2::{Digest, Sha256};

use crate::project::{DATA, walk};

/// 写しの大きさの上限。
const LIMIT: u64 = 200 * 1024 * 1024;
/// 写したファイルの一覧。写しの中に TeX が作ったものと区別する。
const LIST: &str = "copied.txt";
/// ルート文書の隣に、組んだときにできるもの。写しても使わない。
const MADE: &[&str] =
    &["pdf", "aux", "log", "synctex.gz", "dvi", "toc", "lof", "lot", "out", "blg", "fls"];

#[derive(Debug)]
pub enum CopyError {
    TooLarge,
    Io(io::Error),
}

impl From<io::Error> for CopyError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

pub fn folder(project: &Path) -> PathBuf {
    project.join(DATA).join("live")
}

fn stem(root: &str) -> &str {
    root.rsplit_once('.').map_or(root, |(stem, _)| stem)
}

fn is_made(root: &str, path: &str) -> bool {
    let rest = path.strip_prefix(stem(root)).and_then(|rest| rest.strip_prefix('.'));
    rest.is_some_and(|rest| MADE.contains(&rest))
}

/// 写しを最新にする。`texts` は画面で開いている本文で、ディスクの内容より優先する。
/// 変わったファイルだけを書く。
pub fn copy(
    project: &Path,
    root: &str,
    texts: &BTreeMap<String, Vec<u8>>,
) -> Result<PathBuf, CopyError> {
    copy_within(project, &folder(project), root, texts, LIMIT)
}

/// 写す先を選ぶ。画面の写しと分けて、同時に組めるようにする。`live` は作業用のフォルダの中に限る。
pub fn copy_to(
    project: &Path,
    live: &Path,
    root: &str,
    texts: &BTreeMap<String, Vec<u8>>,
) -> Result<PathBuf, CopyError> {
    if !live.starts_with(project.join(DATA)) {
        return Err(io::Error::other("作業用のフォルダの外には写せません").into());
    }
    copy_within(project, live, root, texts, LIMIT)
}

fn copy_within(
    project: &Path,
    live: &Path,
    root: &str,
    texts: &BTreeMap<String, Vec<u8>>,
    limit: u64,
) -> Result<PathBuf, CopyError> {
    let live = live.to_owned();
    // 外を指すリンクに置き換えられていたら、その先を書き換えてしまう。
    for folder in [project.join(DATA), live.clone()] {
        if fs::symlink_metadata(&folder).is_ok_and(|data| !data.is_dir()) {
            return Err(io::Error::other("作業用のフォルダを使えません").into());
        }
    }
    let mut found = Vec::new();
    walk(project, project, &mut found)?;
    found.retain(|file| !is_made(root, &file.path));
    if found.iter().map(|file| file.size).sum::<u64>() > limit {
        return Err(CopyError::TooLarge);
    }
    let list = live.join(DATA).join(LIST);
    fs::create_dir_all(live.join(DATA))?;
    let old: BTreeSet<String> =
        fs::read_to_string(&list).unwrap_or_default().lines().map(str::to_owned).collect();
    let new: BTreeSet<String> =
        found.iter().map(|file| file.path.clone()).chain(texts.keys().cloned()).collect();
    // 途中で止まっても消し残さないように、先に両方を書いておく。
    write_list(&list, old.union(&new))?;
    for path in old.difference(&new) {
        // 手で書き換えられた一覧で、写しの外を消さない。
        if crate::project::join("", path).as_deref() == Some(path) {
            let _ = fs::remove_file(live.join(path));
        }
    }
    for (path, bytes) in texts {
        let target = live.join(path);
        if fs::read(&target).is_ok_and(|now| now == *bytes) {
            continue;
        }
        prepare(&target)?;
        fs::write(&target, bytes)?;
    }
    for file in found.iter().filter(|file| !texts.contains_key(&file.path)) {
        let target = live.join(&file.path);
        let same = fs::metadata(&target).is_ok_and(|now| {
            now.is_file() && now.len() == file.size && now.modified().ok() == file.modified
        });
        if !same {
            prepare(&target)?;
            // 更新日時も写るので、次は変わったものだけを写せる。
            fs::copy(project.join(&file.path), &target)?;
        }
    }
    write_list(&list, new.iter())?;
    Ok(live)
}

fn write_list<'a>(path: &Path, files: impl Iterator<Item = &'a String>) -> io::Result<()> {
    let text: Vec<&str> = files.map(String::as_str).collect();
    fs::write(path, text.join("\n"))
}

/// 置き場所を作り、書き込みを禁じた前の写しをどける。
fn prepare(target: &Path) -> io::Result<()> {
    if let Some(folder) = target.parent() {
        fs::create_dir_all(folder)?;
    }
    if let Ok(data) = fs::metadata(target)
        && data.permissions().readonly()
    {
        let mut permissions = data.permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        fs::set_permissions(target, permissions)?;
        fs::remove_file(target)?;
    }
    Ok(())
}

/// 画像やコードなど、画面で開いていないファイルの状態。変わったかを見るためのもの。
pub fn state(project: &Path, root: &str) -> io::Result<[u8; 32]> {
    let mut found = Vec::new();
    walk(project, project, &mut found)?;
    let mut hash = Sha256::new();
    for file in found {
        let text = [".tex", ".ltx", ".sty", ".cls", ".tmp-texeditor"];
        if is_made(root, &file.path) || text.iter().any(|end| file.path.ends_with(end)) {
            continue;
        }
        let time = file.modified.and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok());
        hash.update(format!("{}\0{}\0{time:?}\n", file.path, file.size));
    }
    Ok(hash.finalize().into())
}

/// 前の写しが、ディスクの本文と同じか。違えば、保存しなかった本文で組んだもの。
pub fn is_same(project: &Path, files: &[String]) -> bool {
    let live = folder(project);
    files.iter().all(|path| {
        fs::read(project.join(path))
            .and_then(|bytes| Ok(bytes == fs::read(live.join(path))?))
            .unwrap_or(false)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::tests::Folder;

    fn texts(pairs: &[(&str, &str)]) -> BTreeMap<String, Vec<u8>> {
        pairs.iter().map(|(path, text)| ((*path).into(), text.as_bytes().to_vec())).collect()
    }

    #[test]
    fn copies_only_what_changed() {
        let folder = Folder::new(&[
            ("main.tex", b"old"),
            ("fig/a.png", b"a"),
            ("b.py", b"b"),
            ("main.pdf", b"p"),
        ]);
        let path = &folder.0;
        let live = copy(path, "main.tex", &texts(&[("main.tex", "new")])).unwrap();
        assert_eq!(fs::read(live.join("main.tex")).unwrap(), b"new");
        assert_eq!(fs::read(path.join("main.tex")).unwrap(), b"old", "元のファイルに触れた");
        assert_eq!(fs::read(live.join("fig/a.png")).unwrap(), b"a");
        assert!(!live.join("main.pdf").exists(), "出力した PDF を写した");
        assert!(!is_same(path, &["main.tex".into()]));

        // TeX が写しの中に作ったものは残し、元から消えたものだけを消す。
        fs::write(live.join("made.aux"), "x").unwrap();
        let time = |path: &Path| fs::metadata(path).unwrap().modified().unwrap();
        let before = time(&live.join("main.tex"));
        let first = state(path, "main.tex").unwrap();
        fs::remove_file(path.join("b.py")).unwrap();
        fs::write(path.join("fig/a.png"), "changed").unwrap();
        assert_ne!(state(path, "main.tex").unwrap(), first);
        copy(path, "main.tex", &texts(&[("main.tex", "new")])).unwrap();
        assert!(live.join("made.aux").exists() && !live.join("b.py").exists());
        assert_eq!(fs::read(live.join("fig/a.png")).unwrap(), b"changed");
        assert_eq!(time(&live.join("main.tex")), before, "同じ内容を書き直した");

        // 開いていないファイルは、ディスクのものに戻る。
        copy(path, "main.tex", &BTreeMap::new()).unwrap();
        assert!(is_same(path, &["main.tex".into()]));
    }

    #[test]
    fn stops_at_the_limit_and_stays_inside() {
        let folder = Folder::new(&[("main.tex", b"0123456789"), ("keep.txt", b"k")]);
        let path = &folder.0;
        let result = copy_within(path, &super::folder(path), "main.tex", &BTreeMap::new(), 5);
        assert!(matches!(result, Err(CopyError::TooLarge)));
        assert!(!super::folder(path).exists());
        let live = copy(path, "main.tex", &BTreeMap::new()).unwrap();
        fs::write(live.join(DATA).join(LIST), "../../keep.txt\nmain.tex").unwrap();
        copy(path, "main.tex", &BTreeMap::new()).unwrap();
        assert!(path.join("keep.txt").exists(), "写しの外を消した");
    }
}
