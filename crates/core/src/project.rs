//! 複数のファイルからなる文書。読み込みの関係、保存、名前の変更、履歴。

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::document::{Document, Edit, EditError};
use crate::encoding::{self, Detected, Encoding};
use crate::index::{Call, Index, Span, Syntax};

/// 文書ごとの設定・履歴・中間ファイルを置くフォルダ。
pub const DATA: &str = ".texeditor";
const MAX_FILES: usize = 20_000;
const MAX_TEXT: u64 = 16 * 1024 * 1024;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub root: Option<String>,
    /// `id@版`
    pub template: Option<String>,
    pub engine: Option<String>,
    /// `comma`（，．）か `kuten`（、。）
    pub punctuation: Option<String>,
    pub encodings: BTreeMap<String, String>,
    /// 一覧で自動判定できない見出しのコマンドと階層。
    pub headings: BTreeMap<String, u8>,
    /// `texed commit` のときに、組めることを条件にする。
    pub commit_build: bool,
    pub output: crate::output::Settings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum AssetKind {
    Image,
    Code,
    Style,
    Bibliography,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asset {
    pub path: String,
    pub kind: AssetKind,
    pub size: u64,
}

#[derive(Debug)]
pub struct File {
    pub document: Document,
    /// 構造の索引と、それを作った本文の番号。本文が変わったら、次に使うときに作り直す。
    index: Mutex<(Option<u64>, Arc<Index>)>,
    /// 読んだときの内容。ほかのアプリの変更に気づくため。
    disk: [u8; 32],
}

impl File {
    /// いまの本文に合った索引と、作り直したかどうか。
    fn fresh_index(&self, syntax: &Syntax) -> (Arc<Index>, bool) {
        let mut slot = self.index.lock().unwrap_or_else(PoisonError::into_inner);
        let stale = slot.0 != Some(self.document.revision());
        if stale {
            *slot =
                (Some(self.document.revision()), Arc::new(Index::build(&self.document, syntax)));
        }
        (slot.1.clone(), stale)
    }
}

#[derive(Debug)]
pub struct Project {
    pub folder: PathBuf,
    pub settings: Settings,
    pub files: BTreeMap<String, File>,
    pub assets: Vec<Asset>,
    /// 文字コードを決められなかったファイルと候補。
    pub undecided: Vec<(String, Vec<Encoding>)>,
    pub unreadable: Vec<String>,
    syntax: Syntax,
    group: u64,
}

/// 開いているファイルが、読んだ後に変わったかを調べるもの。画面とは別のスレッドで使う。
pub struct Watched {
    folder: PathBuf,
    files: Vec<(String, [u8; 32])>,
}

/// 前に見たときの、大きさと更新時刻。
pub type Stamps = BTreeMap<String, (u64, Option<SystemTime>)>;

/// ほかのアプリが変えたファイル。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outside {
    pub path: String,
    pub bytes: Vec<u8>,
    /// 読んだときの内容。調べている間に保存したものと見分ける。
    known: [u8; 32],
}

impl Watched {
    fn stamps(&self) -> Stamps {
        let stamp = |(path, _): &(String, [u8; 32])| {
            let data = fs::metadata(self.folder.join(path)).ok()?;
            Some((path.clone(), (data.len(), data.modified().ok())))
        };
        self.files.iter().filter_map(stamp).collect()
    }

    /// 大きさか時刻が `seen` と違うファイルだけを読む。変わったものと、次に渡す `seen` を返す。
    /// 変わったものは、取り込むまで何度でも見つかるように、`seen` に入れない。
    pub fn look(&self, seen: &Stamps) -> (Vec<Outside>, Stamps) {
        let mut now = self.stamps();
        let mut found = Vec::new();
        for (path, known) in &self.files {
            if !now.contains_key(path) || now.get(path) == seen.get(path) {
                continue;
            }
            match fs::read(self.folder.join(path)) {
                Ok(bytes) if digest(&bytes) == *known => {}
                Ok(bytes) => found.push(Outside { path: path.clone(), bytes, known: *known }),
                Err(_) => {
                    now.remove(path);
                }
            }
        }
        if !found.is_empty() {
            // 書いている途中のものは、次に見る。
            std::thread::sleep(Duration::from_millis(100));
            let after = self.stamps();
            for outside in &found {
                now.remove(&outside.path);
            }
            let steady = |outside: &Outside| {
                let size = after.get(&outside.path).map(|(size, _)| *size);
                size == Some(outside.bytes.len() as u64)
            };
            found.retain(steady);
        }
        (found, now)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RelationKind {
    Tex,
    Image,
    Code,
    Bibliography,
    Style,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Relation {
    pub from: String,
    pub span: Span,
    /// ソースに書いてあるとおりの名前と、その範囲。
    pub written: String,
    pub name_span: Span,
    /// 見つかったファイル。
    pub target: Option<String>,
    pub kind: RelationKind,
}

#[derive(Debug)]
pub enum SaveError {
    Io(io::Error),
    /// この文字コードで書けない文字がある。
    Unencodable(char),
    ChangedOnDisk,
    Unknown,
}

impl std::fmt::Display for SaveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(f, "保存できません（{error}）"),
            Self::Unencodable(c) => {
                write!(f, "「{c}」は、このファイルの文字コードで保存できません")
            }
            Self::ChangedOnDisk => write!(f, "ほかのアプリがこのファイルを変更しています"),
            Self::Unknown => write!(f, "ファイルが見つかりません"),
        }
    }
}

impl From<io::Error> for SaveError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl Project {
    /// フォルダか `.tex` を開く。
    pub fn open(path: &Path) -> io::Result<Self> {
        let path = plain(&path.canonicalize()?);
        let (folder, chosen) = if path.is_dir() {
            (path, None)
        } else {
            let name = path.file_name().map(|name| name.to_string_lossy().into_owned());
            (path.parent().unwrap_or(&path).to_owned(), name)
        };
        let settings = fs::read_to_string(folder.join(DATA).join("project.toml"))
            .ok()
            .and_then(|text| toml::from_str(&text).ok())
            .unwrap_or_default();
        let mut project = Self {
            folder,
            settings,
            files: BTreeMap::new(),
            assets: Vec::new(),
            undecided: Vec::new(),
            unreadable: Vec::new(),
            syntax: Syntax::default(),
            group: 1 << 32,
        };
        project.scan()?;
        if project.settings.root.as_ref().is_none_or(|root| !project.files.contains_key(root)) {
            project.settings.root = match (project.root_candidates().as_slice(), chosen) {
                (candidates, Some(chosen)) if candidates.contains(&chosen) => Some(chosen),
                ([only], _) => Some(only.clone()),
                _ => None,
            };
        }
        Ok(project)
    }

    /// フォルダを見直す。開いている本文はそのまま残す。
    pub fn scan(&mut self) -> io::Result<()> {
        let mut found = Vec::new();
        walk(&self.folder, &self.folder, &mut found)?;
        self.assets.clear();
        self.undecided.clear();
        self.unreadable.clear();
        let mut seen = HashSet::new();
        for Found { path, size, .. } in found {
            let extension = path.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
            match extension.as_deref() {
                Some("tex" | "ltx" | "sty" | "cls") => {
                    seen.insert(path.clone());
                    if !self.files.contains_key(&path) {
                        if size > MAX_TEXT {
                            self.unreadable.push(path);
                        } else {
                            self.load(&path, None)?;
                        }
                    }
                }
                _ => {
                    let kind = kind_of(extension.as_deref().unwrap_or(""));
                    if is_bibliography(&path) && size <= MAX_TEXT {
                        seen.insert(path.clone());
                        self.load_bibliography(&path);
                    }
                    self.assets.push(Asset { path, kind, size });
                }
            }
        }
        self.files.retain(|path, file| seen.contains(path) || file.document.is_modified());
        Ok(())
    }

    /// 文献のファイルも、検索と置換のために本文として持つ。ほかのアプリで直されることが多いので、
    /// ここで変えていなければ、ディスクの内容に合わせる。読めないものは、ただの素材のままにする。
    fn load_bibliography(&mut self, path: &str) {
        let Ok(bytes) = fs::read(self.folder.join(path)) else { return };
        let known = self.files.get(path);
        if known.is_some_and(|file| file.document.is_modified() || file.disk == digest(&bytes)) {
            return;
        }
        if known.is_some() {
            self.refill(path, &bytes, 0);
            return;
        }
        let Detected::Certain(encoding) = encoding::detect(&bytes) else { return };
        let Some(text) = encoding.decode(&bytes) else { return };
        self.keep(path, text, encoding, &bytes);
    }

    /// 開いているファイルを、ディスクの新しい内容に合わせる。`at` のあった行の位置を返す。
    fn refill(&mut self, path: &str, bytes: &[u8], at: usize) -> Option<usize> {
        let saved = self.settings.encodings.contains_key(path);
        let file = self.files.get_mut(path)?;
        let encoding = match encoding::detect(bytes) {
            // 半角だけなら、どの文字コードでも同じ。いまのものを保つ。
            Detected::Certain(found)
                if !saved && !(found == Encoding::Utf8 && bytes.is_ascii()) =>
            {
                found
            }
            _ => file.document.encoding(),
        };
        let text = encoding.decode(bytes)?;
        let at = file.document.reload(&text, encoding, at);
        file.disk = digest(bytes);
        Some(at)
    }

    /// ほかのアプリの変更を調べるもの。
    pub fn watched(&self) -> Watched {
        let files = self.files.iter().map(|(path, file)| (path.clone(), file.disk)).collect();
        Watched { folder: self.folder.clone(), files }
    }

    /// 調べている間に、こちらで保存したものではないか。
    pub fn is_outside(&self, found: &Outside) -> bool {
        self.disk(&found.path) == Some(found.known)
    }

    /// ほかのアプリの変更を取り込む。ここで変えたまま保存していないファイルと、読めないものには
    /// 触れない。`at` のあった行の位置を返す。
    pub fn take_outside(&mut self, found: &Outside, at: usize) -> Option<usize> {
        if self.document(&found.path)?.is_modified() || !self.is_outside(found) {
            return None;
        }
        self.refill(&found.path, &found.bytes, at)
    }

    fn keep(&mut self, path: &str, text: String, encoding: Encoding, bytes: &[u8]) {
        let document = Document::new(text, encoding, self.syntax.verbatim.clone());
        let index = Arc::new(Index::build(&document, &self.syntax));
        let index = Mutex::new((Some(document.revision()), index));
        self.files.insert(path.to_owned(), File { document, index, disk: digest(bytes) });
    }

    /// 読んだときの、ディスクの内容のハッシュ。
    pub fn disk(&self, path: &str) -> Option<[u8; 32]> {
        self.files.get(path).map(|file| file.disk)
    }

    /// 開いているファイルの本文を `bytes` に取り替える。ディスクには触れない。
    /// ディスクの文字コードが後から変わっていても、前の文字コードで読む。
    pub fn overlay(&mut self, path: &str, bytes: &[u8]) -> io::Result<()> {
        let missing = || io::Error::other(format!("「{path}」がありません"));
        let file = self.files.get(path).ok_or_else(missing)?;
        let (encoding, disk) = (file.document.encoding(), file.disk);
        let others = match encoding::detect(bytes) {
            Detected::Certain(found) => vec![found],
            Detected::Ambiguous(found) => found,
            Detected::Unknown => Vec::new(),
        };
        let (encoding, text) = std::iter::once(encoding)
            .chain(others)
            .find_map(|encoding| Some((encoding, encoding.decode(bytes)?)))
            .ok_or_else(|| io::Error::other(format!("「{path}」の文字コードを読めません")))?;
        self.keep(path, text, encoding, bytes);
        if let Some(file) = self.files.get_mut(path) {
            file.disk = disk;
        }
        Ok(())
    }

    /// 文字コードを指定して読む。指定がなければ、設定、自動判定の順。
    pub fn load(&mut self, path: &str, chosen: Option<Encoding>) -> io::Result<()> {
        let bytes = fs::read(self.folder.join(path))?;
        let saved =
            self.settings.encodings.get(path).and_then(|name| {
                Encoding::ALL.into_iter().find(|encoding| encoding.name() == name)
            });
        let encoding = match chosen.or(saved) {
            Some(encoding) => encoding,
            None => match encoding::detect(&bytes) {
                Detected::Certain(encoding) => encoding,
                Detected::Ambiguous(candidates) => {
                    self.undecided.push((path.to_owned(), candidates));
                    return Ok(());
                }
                Detected::Unknown => {
                    self.unreadable.push(path.to_owned());
                    return Ok(());
                }
            },
        };
        let Some(text) = encoding.decode(&bytes) else {
            self.unreadable.push(path.to_owned());
            return Ok(());
        };
        if chosen.is_some() {
            self.settings.encodings.insert(path.to_owned(), encoding.name().to_owned());
            self.undecided.retain(|(undecided, _)| undecided != path);
        }
        self.keep(path, text, encoding, &bytes);
        Ok(())
    }

    pub fn syntax(&self) -> &Syntax {
        &self.syntax
    }

    pub fn set_syntax(&mut self, mut syntax: Syntax) {
        syntax.headings.extend(self.settings.headings.clone());
        if self.syntax == syntax {
            return;
        }
        self.syntax = syntax;
        for file in self.files.values_mut() {
            file.document.set_verbatim(self.syntax.verbatim.clone());
            file.index.get_mut().unwrap_or_else(PoisonError::into_inner).0 = None;
        }
        self.refresh();
    }

    /// 変わったファイルの索引だけを作り直す。作り直した数を返す。
    pub fn refresh(&mut self) -> usize {
        let mut rebuilt = 0;
        for file in self.files.values() {
            rebuilt += usize::from(file.fresh_index(&self.syntax).1);
        }
        rebuilt
    }

    pub fn index(&self, path: &str) -> Option<Arc<Index>> {
        self.files.get(path).map(|file| file.fresh_index(&self.syntax).0)
    }

    pub fn document(&self, path: &str) -> Option<&Document> {
        self.files.get(path).map(|file| &file.document)
    }

    pub fn document_mut(&mut self, path: &str) -> Option<&mut Document> {
        self.files.get_mut(path).map(|file| &mut file.document)
    }

    // ---- ルート文書と読み込み ----

    /// `\documentclass` を持ち、ほかから読み込まれていないファイル。
    pub fn root_candidates(&self) -> Vec<String> {
        let included: BTreeSet<_> = self
            .files
            .keys()
            .flat_map(|path| self.relations_of(path))
            .filter_map(|relation| relation.target)
            .collect();
        self.files
            .iter()
            .filter(|(path, file)| {
                file.fresh_index(&self.syntax).0.class.is_some() && !included.contains(*path)
            })
            .filter(|(path, _)| !is_style(path))
            .map(|(path, _)| path.clone())
            .collect()
    }

    pub fn root(&self) -> Option<&str> {
        self.settings.root.as_deref()
    }

    /// 読み込みの起点になるフォルダ（ルート文書のあるところ）。
    fn base(&self) -> &str {
        self.root().and_then(|root| root.rsplit_once('/')).map_or("", |(folder, _)| folder)
    }

    pub fn relations_of(&self, path: &str) -> Vec<Relation> {
        let Some(file) = self.files.get(path) else { return Vec::new() };
        let text = file.document.text();
        let index = file.fresh_index(&self.syntax).0;
        let mut found = Vec::new();
        let mut add = |call: &Call, argument: usize, kind: RelationKind, extensions: &[&str]| {
            let Some(argument) = call.required(argument) else { return };
            let mut start = argument.span.start;
            for part in text[argument.span.clone()].split(',') {
                let written = part.trim();
                let lead = part.len() - part.trim_start().len();
                if !written.is_empty() && !written.contains(['#', '\\']) {
                    found.push(Relation {
                        from: path.to_owned(),
                        span: call.span.clone(),
                        written: written.to_owned(),
                        name_span: start + lead..start + lead + written.len(),
                        target: self.resolve(written, extensions),
                        kind,
                    });
                }
                start += part.len() + 1;
            }
        };
        for call in &index.inputs {
            match call.name.as_str() {
                "input" | "include" | "subfile" => {
                    add(call, 0, RelationKind::Tex, &["", "tex"]);
                }
                "bibliography" => add(call, 0, RelationKind::Bibliography, &["", "bib"]),
                "addbibresource" => add(call, 0, RelationKind::Bibliography, &["", "bib"]),
                "inputminted" => add(call, 1, RelationKind::Code, &[""]),
                _ => add(call, 0, RelationKind::Code, &[""]),
            }
        }
        for call in &index.images {
            add(call, 0, RelationKind::Image, &["", "pdf", "png", "jpg", "jpeg", "eps"]);
        }
        if let Some(name) = index.class.as_ref().and_then(|class| class.required(0))
            && let Some(target) = self.resolve(&text[name.span.clone()], &["cls"])
        {
            found.push(Relation {
                from: path.to_owned(),
                span: name.outer(),
                written: text[name.span.clone()].to_owned(),
                name_span: name.span.clone(),
                target: Some(target),
                kind: RelationKind::Style,
            });
        }
        for package in &index.packages {
            if let Some(target) = self.resolve(&package.name, &["sty"]) {
                found.push(Relation {
                    from: path.to_owned(),
                    span: package.span.clone(),
                    written: package.name.clone(),
                    name_span: package.name_span.clone(),
                    target: Some(target),
                    kind: RelationKind::Style,
                });
            }
        }
        found
    }

    /// ソースに書く名前。TeX は、最初に読むファイルのあるフォルダから探す。
    pub fn written(&self, path: &str) -> String {
        relative(self.base(), path)
    }

    /// 最初に読むファイルの隣にある、`name` のフォルダ。
    pub fn beside_root(&self, name: &str) -> String {
        join(self.base(), name).unwrap_or_else(|| name.to_owned())
    }

    /// ソースに書かれた名前から、プロジェクト内のファイルを探す。
    fn resolve(&self, written: &str, extensions: &[&str]) -> Option<String> {
        let mut folders = vec![self.base().to_owned()];
        folders.extend(self.graphics_paths());
        for folder in &folders {
            for extension in extensions {
                let name = if extension.is_empty() {
                    written.to_owned()
                } else {
                    format!("{written}.{extension}")
                };
                let Some(path) = join(folder, &name) else { continue };
                // Windows のファイル名は大文字と小文字を区別しない。
                let same = |known: &str| known.eq_ignore_ascii_case(&path);
                if let Some(known) = self.files.keys().find(|known| same(known)) {
                    return Some(known.clone());
                }
                if let Some(asset) = self.assets.iter().find(|asset| same(&asset.path)) {
                    return Some(asset.path.clone());
                }
            }
        }
        None
    }

    fn graphics_paths(&self) -> Vec<String> {
        self.written_graphics_paths()
            .iter()
            .filter_map(|folder| join(self.base(), folder))
            .collect()
    }

    fn written_graphics_paths(&self) -> Vec<String> {
        let Some(file) = self.root().and_then(|root| self.files.get(root)) else {
            return Vec::new();
        };
        let text = file.document.text();
        file.fresh_index(&self.syntax)
            .0
            .settings
            .iter()
            .filter(|call| call.name == "graphicspath")
            .filter_map(|call| call.required(0))
            .flat_map(|argument| text[argument.span.clone()].split(['{', '}']))
            .map(|folder| folder.trim().to_owned())
            .filter(|folder| !folder.is_empty())
            .collect()
    }

    /// 文書のフォルダの外を、`../` で読んでいるか。写しでは読めない。
    pub fn reads_outside(&self) -> bool {
        let outside = |name: &str| {
            let absolute = name.starts_with(['/', '\\']) || name.contains(':');
            !absolute && join(self.base(), name).is_none()
        };
        let read = |path: &String| {
            let relations = self.relations_of(path);
            relations.iter().any(|relation| outside(&relation.written))
        };
        self.written_graphics_paths().iter().any(|folder| outside(folder))
            || self.reachable().iter().chain(&self.styles()).any(read)
    }

    /// ルート文書から読み込まれる順の `.tex`。
    pub fn reachable(&self) -> Vec<String> {
        let mut order = Vec::new();
        if let Some(root) = self.root() {
            self.visit(root, &mut order);
        }
        order
    }

    /// 文書が使う、手元のスタイルファイル。
    pub fn styles(&self) -> Vec<String> {
        let mut found: Vec<String> = Vec::new();
        let mut next = self.reachable();
        while let Some(path) = next.pop() {
            for relation in self.relations_of(&path) {
                if let (RelationKind::Style, Some(target)) = (relation.kind, relation.target)
                    && !found.contains(&target)
                {
                    next.push(target.clone());
                    found.push(target);
                }
            }
        }
        found.sort();
        found
    }

    fn visit(&self, path: &str, order: &mut Vec<String>) {
        if order.iter().any(|known| known == path) || !self.files.contains_key(path) {
            return;
        }
        order.push(path.to_owned());
        for relation in self.relations_of(path) {
            if let (RelationKind::Tex, Some(target)) = (relation.kind, &relation.target) {
                self.visit(target, order);
            }
        }
    }

    /// ファイルの名前を変えたときに直す参照。
    pub fn rename_edits(&self, old: &str, new: &str) -> BTreeMap<String, Vec<Edit>> {
        let base = self.base();
        let mut edits: BTreeMap<String, Vec<Edit>> = BTreeMap::new();
        for path in self.files.keys() {
            for relation in self.relations_of(path) {
                if relation.target.as_deref() != Some(old) {
                    continue;
                }
                let mut name = relative(base, new);
                // 拡張子を省いて書いてあれば、省いたままにする。
                let short = Path::new(&relation.written).extension().is_none()
                    || relation.kind == RelationKind::Style;
                if short && let Some((stem, _)) = name.rsplit_once('.') {
                    name = stem.to_owned();
                }
                edits.entry(path.clone()).or_default().push(Edit::new(relation.name_span, name));
            }
        }
        edits
    }

    /// ファイルを動かし、参照を直す。元の場所に戻すのは取り消しではなく、もう一度この操作で行う。
    pub fn rename(&mut self, old: &str, new: &str) -> Result<(), SaveError> {
        let new = join("", new).ok_or(SaveError::Unknown)?;
        let (from, to) = (self.folder.join(old), self.folder.join(&new));
        if !from.exists() || to.exists() {
            return Err(SaveError::Unknown);
        }
        let edits = self.rename_edits(old, &new);
        if let Some(folder) = to.parent() {
            fs::create_dir_all(folder)?;
        }
        fs::rename(&from, &to)?;
        if let Some(file) = self.files.remove(old) {
            self.files.insert(new.clone(), file);
        }
        if self.root() == Some(old) {
            self.settings.root = Some(new.clone());
        }
        let edits = edits
            .into_iter()
            .map(|(path, edits)| (if path == old { new.clone() } else { path }, edits))
            .collect();
        self.apply(edits, "ファイル名の変更").map_err(|_| SaveError::Unknown)?;
        self.scan()?;
        Ok(())
    }

    // ---- 編集と保存 ----

    /// 複数のファイルをまとめて変える。1つでもできなければ、何も変えない。
    pub fn apply(
        &mut self,
        edits: BTreeMap<String, Vec<Edit>>,
        label: &str,
    ) -> Result<(), EditError> {
        self.group += 1;
        for (path, edits) in &edits {
            let file = self.files.get(path).ok_or(EditError::BadRange)?;
            file.document.trial(edits, 0..file.document.text().len())?;
        }
        for (path, edits) in edits {
            if let Some(file) = self.files.get_mut(&path) {
                file.document.apply_group(edits, label, self.group, false)?;
            }
        }
        self.refresh();
        Ok(())
    }

    /// `path` の直前の変更を戻す。同時に変えたほかのファイルも戻す。
    pub fn undo(&mut self, path: &str) -> Option<usize> {
        let group = self.document(path)?.undo_group()?;
        self.step(path, group, Document::undo_group, Document::undo)
    }

    pub fn redo(&mut self, path: &str) -> Option<usize> {
        let group = self.document(path)?.redo_group()?;
        self.step(path, group, Document::redo_group, Document::redo)
    }

    fn step(
        &mut self,
        path: &str,
        group: u64,
        next: impl Fn(&Document) -> Option<u64>,
        step: impl Fn(&mut Document) -> Option<usize>,
    ) -> Option<usize> {
        let shared = group > 1 << 32;
        let mut place = None;
        for (name, file) in &mut self.files {
            let mine = name == path;
            if (mine || shared) && next(&file.document) == Some(group) {
                let at = step(&mut file.document);
                if mine {
                    place = at;
                }
            }
        }
        self.refresh();
        place
    }

    pub fn modified(&self) -> Vec<String> {
        self.files
            .iter()
            .filter(|(_, file)| file.document.is_modified())
            .map(|(path, _)| path.clone())
            .collect()
    }

    pub fn save(&mut self, path: &str, force: bool) -> Result<(), SaveError> {
        let target = self.folder.join(path);
        let file = self.files.get_mut(path).ok_or(SaveError::Unknown)?;
        let bytes = file.document.to_bytes().map_err(SaveError::Unencodable)?;
        if !force && fs::read(&target).is_ok_and(|current| digest(&current) != file.disk) {
            return Err(SaveError::ChangedOnDisk);
        }
        write_whole(&target, &bytes)?;
        file.disk = digest(&bytes);
        file.document.mark_saved();
        Ok(())
    }

    pub fn save_settings(&self) -> io::Result<()> {
        let folder = self.folder.join(DATA);
        fs::create_dir_all(&folder)?;
        let text = toml::to_string(&self.settings).map_err(io::Error::other)?;
        write_whole(&folder.join("project.toml"), text.as_bytes())
    }

    // ---- 履歴 ----

    /// 変換の前後を残す。
    pub fn record(&self, label: &str, time: u64, before: &[(String, Vec<u8>)]) -> io::Result<()> {
        let folder = self.folder.join(DATA).join("history");
        fs::create_dir_all(folder.join("objects"))?;
        let store = |bytes: &[u8]| -> io::Result<String> {
            let name = hex(&digest(bytes));
            let path = folder.join("objects").join(&name);
            if !path.exists() {
                write_whole(&path, bytes)?;
            }
            Ok(name)
        };
        let mut files = Vec::new();
        for (path, old) in before {
            let Some(Ok(new)) = self.document(path).map(Document::to_bytes) else { continue };
            files.push(HistoryFile {
                path: path.clone(),
                before: store(old)?,
                after: store(&new)?,
            });
        }
        let mut history = self.history();
        history.entry.push(HistoryEntry { time, label: label.to_owned(), file: files });
        let text = toml::to_string(&history).map_err(io::Error::other)?;
        write_whole(&folder.join("index.toml"), text.as_bytes())
    }

    pub fn history(&self) -> History {
        fs::read_to_string(self.folder.join(DATA).join("history").join("index.toml"))
            .ok()
            .and_then(|text| toml::from_str(&text).ok())
            .unwrap_or_default()
    }

    /// 履歴の前の内容に戻す編集。いまと同じファイルは含めない。
    pub fn restore_edits(&self, entry: &HistoryEntry) -> io::Result<BTreeMap<String, Vec<Edit>>> {
        let objects = self.folder.join(DATA).join("history").join("objects");
        let mut edits = BTreeMap::new();
        for file in &entry.file {
            if file.before.len() != 64 || !file.before.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(io::Error::other("履歴が壊れています"));
            }
            let bytes = fs::read(objects.join(&file.before))?;
            let Some(document) = self.document(&file.path) else { continue };
            let text = document
                .encoding()
                .decode(&bytes)
                .ok_or_else(|| io::Error::other("履歴の文字コードが違います"))?;
            if text != document.text() {
                edits.insert(file.path.clone(), vec![Edit::new(0..document.text().len(), text)]);
            }
        }
        Ok(edits)
    }

    /// 履歴の前の内容に戻す。戻した操作も取り消せる。
    pub fn restore(&mut self, entry: &HistoryEntry) -> io::Result<()> {
        let edits = self.restore_edits(entry)?;
        self.apply(edits, &format!("「{}」の前に戻す", entry.label)).map_err(io::Error::other)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct History {
    pub entry: Vec<HistoryEntry>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub time: u64,
    pub label: String,
    #[serde(default)]
    pub file: Vec<HistoryFile>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HistoryFile {
    pub path: String,
    pub before: String,
    pub after: String,
}

/// フォルダの中のファイル。
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Found {
    pub path: String,
    pub size: u64,
    pub modified: Option<std::time::SystemTime>,
}

pub(crate) fn walk(root: &Path, folder: &Path, found: &mut Vec<Found>) -> io::Result<()> {
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        let kind = entry.file_type()?;
        // リンクはたどらない（外へ出たり、輪になったりするため）。
        if kind.is_dir() {
            walk(root, &entry.path(), found)?;
        } else if kind.is_file() {
            if found.len() >= MAX_FILES {
                return Err(io::Error::other("ファイルが多すぎます"));
            }
            if let Ok(path) = entry.path().strip_prefix(root) {
                let data = entry.metadata()?;
                let modified = data.modified().ok();
                found.push(Found { path: slashes(path), size: data.len(), modified });
            }
        }
    }
    found.sort();
    Ok(())
}

pub fn is_style(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, e)| matches!(&*e.to_ascii_lowercase(), "sty" | "cls"))
}

pub fn is_bibliography(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, e)| e.eq_ignore_ascii_case("bib"))
}

fn kind_of(extension: &str) -> AssetKind {
    match extension {
        "png" | "jpg" | "jpeg" | "pdf" | "eps" | "svg" | "bmp" | "gif" => AssetKind::Image,
        "sty" | "cls" | "def" | "clo" => AssetKind::Style,
        "bib" | "bst" | "bbx" | "cbx" => AssetKind::Bibliography,
        "c" | "h" | "cpp" | "hpp" | "cc" | "java" | "py" | "sql" | "rs" | "js" | "ts" | "cs"
        | "go" | "rb" | "m" | "r" | "sh" | "txt" | "v" | "vhd" => AssetKind::Code,
        _ => AssetKind::Other,
    }
}

/// 図に使えるファイルか。
pub fn is_image(path: &Path) -> bool {
    let extension = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase());
    kind_of(extension.as_deref().unwrap_or("")) == AssetKind::Image
}

pub fn slashes(path: &Path) -> String {
    path.components()
        .filter_map(|part| match part {
            Component::Normal(name) => Some(name.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// `folder` からの相対の名前を、プロジェクトからの名前にする。外へ出るものは `None`。
pub fn join(folder: &str, name: &str) -> Option<String> {
    let name = name.replace('\\', "/");
    if name.starts_with('/') || name.contains(':') {
        return None;
    }
    let mut parts: Vec<&str> = folder.split('/').filter(|part| !part.is_empty()).collect();
    for part in name.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

/// `base` から見た名前。
fn relative(base: &str, path: &str) -> String {
    let from: Vec<&str> = base.split('/').filter(|part| !part.is_empty()).collect();
    let to: Vec<&str> = path.split('/').collect();
    let same = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let mut parts = vec![".."; from.len() - same];
    parts.extend(&to[same..]);
    parts.join("/")
}

/// `\\?\` を外す。TeX の各プログラムが受け付けないため。
pub fn plain(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC") => PathBuf::from(rest),
        _ => path.to_owned(),
    }
}

pub fn digest(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// 途中で止まっても元のファイルが壊れないように、別名で書いてから置き換える。
pub fn write_whole(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(".tmp-texeditor");
    let temporary = path.with_file_name(name);
    fs::write(&temporary, bytes)?;
    fs::rename(&temporary, path).inspect_err(|_| {
        let _ = fs::remove_file(&temporary);
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn takes_changes_made_by_other_programs() {
        let (sjis, _, _) = encoding_rs::SHIFT_JIS.encode("目的\n本文\n");
        let folder = Folder::new(&[("main.tex", &sjis), ("b.tex", b"b\n")]);
        let mut project = Project::open(&folder.0).unwrap();
        let (found, seen) = project.watched().look(&Stamps::new());
        assert!(found.is_empty() && seen.len() == 2);
        assert_eq!(project.watched().look(&seen), (Vec::new(), seen.clone()));

        let (new, _, _) = encoding_rs::SHIFT_JIS.encode("足した行\n目的\n本文\n");
        fs::write(folder.0.join("main.tex"), &new).unwrap();
        let (found, later) = project.watched().look(&seen);
        assert_eq!(found.len(), 1);
        // 取り込むまで、何度でも見つかる。
        assert_eq!(project.watched().look(&later).0, found);
        // 保存していない変更があれば、触れない。
        project.document_mut("main.tex").unwrap().apply(vec![Edit::insert(0, "x")], "x").unwrap();
        assert_eq!(project.take_outside(&found[0], 0), None);
        assert!(project.document("main.tex").unwrap().text().starts_with('x'));
        project.undo("main.tex");
        let at = "目的\n".len();
        let moved = project.take_outside(&found[0], at).unwrap();
        let document = project.document("main.tex").unwrap();
        assert_eq!(&document.text()[moved..], "本文\n");
        assert_eq!(document.to_bytes().unwrap(), new.as_ref());
        assert!(project.modified().is_empty());
        // 取り込んだ後は、そのまま保存できる。
        project.save("main.tex", false).unwrap();
        // 古い結果は使わない。
        assert_eq!(project.take_outside(&found[0], 0), None);
        assert!(project.watched().look(&later).0.is_empty());
    }

    /// 終わると消える作業フォルダ。
    pub(crate) struct Folder(pub PathBuf);

    impl Folder {
        pub(crate) fn new(files: &[(&str, &[u8])]) -> Self {
            use std::sync::atomic::{AtomicU32, Ordering};
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let number = NEXT.fetch_add(1, Ordering::Relaxed);
            let folder =
                std::env::temp_dir().join(format!("te-core-{}-{number}", std::process::id()));
            for (path, bytes) in files {
                let path = folder.join(path);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, bytes).unwrap();
            }
            Self(folder)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const MAIN: &[u8] = b"\\documentclass{article}\r\n\\begin{document}\r\n\\input{part/a}\r\n\\includegraphics{figure/x}\r\n\\end{document}\r\n";

    fn sample() -> Folder {
        Folder::new(&[
            ("main.tex", MAIN),
            ("part/a.tex", b"\\section{A}\r\n\\includegraphics{figure/x.png}\\input{none}\r\n"),
            ("figure/x.png", b"png"),
            ("figure/y.png", b"png"),
        ])
    }

    #[test]
    fn notices_files_outside_the_folder() {
        let outside = |body: &str| {
            let text =
                format!("\\documentclass{{article}}\n\\begin{{document}}{body}\\end{{document}}");
            let folder = Folder::new(&[("sub/main.tex", text.as_bytes()), ("a.png", b"")]);
            let mut project = Project::open(&folder.0).unwrap();
            project.settings.root = Some("sub/main.tex".into());
            project.reads_outside()
        };
        assert!(!outside("\\includegraphics{../a.png}\\input{none}"), "フォルダの中");
        assert!(!outside("\\includegraphics{C:/x/a.png}"), "写しからも同じ所を読む");
        assert!(outside("\\includegraphics{../../a.png}"));
        assert!(outside("\\graphicspath{{../../img/}}"));
        assert!(outside("\\input{../../common}"));
    }

    #[test]
    fn finds_the_root_and_relations() {
        let folder = sample();
        let project = Project::open(&folder.0).unwrap();
        assert_eq!(project.root(), Some("main.tex"));
        assert_eq!(project.reachable(), ["main.tex", "part/a.tex"]);
        let relations = project.relations_of("part/a.tex");
        assert_eq!(relations.len(), 2);
        assert!(relations.iter().any(|r| r.written == "none" && r.target.is_none()));
        assert_eq!(project.relations_of("main.tex")[1].target.as_deref(), Some("figure/x.png"));
    }

    #[test]
    fn rename_updates_references_and_undoes_together() {
        let folder = sample();
        let mut project = Project::open(&folder.0).unwrap();
        project.rename("figure/x.png", "img/z.png").unwrap();
        assert!(project.document("main.tex").unwrap().text().contains("{img/z}"));
        assert!(project.document("part/a.tex").unwrap().text().contains("{img/z.png}"));
        assert!(folder.0.join("img/z.png").exists());
        project.undo("main.tex");
        assert!(
            project.modified().is_empty()
                || project.document("part/a.tex").unwrap().text().contains("figure/x.png")
        );
        assert!(matches!(project.rename("figure/y.png", "../out.png"), Err(SaveError::Unknown)));
    }

    #[test]
    fn saving_keeps_encoding_and_notices_other_writers() {
        let text =
            "\\documentclass{jarticle}\r\n\\begin{document}\r\n目的を書く．\r\n\\end{document}\r\n";
        let bytes = Encoding::ShiftJis.encode(text).unwrap();
        let folder = Folder::new(&[("a.tex", &bytes)]);
        let mut project = Project::open(&folder.0).unwrap();
        let document = project.document_mut("a.tex").unwrap();
        let at = document.text().find("を書く").unwrap();
        document.apply(vec![Edit::insert(at, "地")], "x").unwrap();
        project.save("a.tex", false).unwrap();
        let saved = fs::read(folder.0.join("a.tex")).unwrap();
        assert_eq!(saved, Encoding::ShiftJis.encode(&text.replace("目的", "目的地")).unwrap());

        fs::write(folder.0.join("a.tex"), b"other").unwrap();
        let document = project.document_mut("a.tex").unwrap();
        document.apply(vec![Edit::insert(0, "%")], "x").unwrap();
        assert!(matches!(project.save("a.tex", false), Err(SaveError::ChangedOnDisk)));
        let document = project.document_mut("a.tex").unwrap();
        document.apply(vec![Edit::insert(0, "😀")], "x").unwrap();
        assert!(matches!(project.save("a.tex", true), Err(SaveError::Unencodable('😀'))));
        assert_eq!(fs::read(folder.0.join("a.tex")).unwrap(), b"other");
    }

    #[test]
    fn history_restores_the_text_before_a_change() {
        let folder = sample();
        let mut project = Project::open(&folder.0).unwrap();
        let before = vec![("main.tex".to_owned(), MAIN.to_vec())];
        let edits = [("main.tex".to_owned(), vec![Edit::insert(0, "% x\r\n")])].into();
        project.apply(edits, "試し").unwrap();
        project.record("試し", 1, &before).unwrap();
        let entry = project.history().entry[0].clone();
        project.restore(&entry).unwrap();
        assert_eq!(project.document("main.tex").unwrap().to_bytes().unwrap(), MAIN);
    }

    #[test]
    fn only_changed_files_are_indexed_again() {
        let folder = sample();
        let mut project = Project::open(&folder.0).unwrap();
        assert_eq!(project.refresh(), 0);
        project.document_mut("main.tex").unwrap().type_text(Edit::insert(0, "%")).unwrap();
        assert_eq!(project.refresh(), 1);
        // 作り直しを頼まなくても、索引は本文とずれない。
        project.document_mut("main.tex").unwrap().type_text(Edit::insert(0, "あ")).unwrap();
        let index = project.index("main.tex").unwrap();
        assert_eq!(
            index.tokens.last().map(|t| t.end),
            Some(project.document("main.tex").unwrap().text().len())
        );
    }

    #[test]
    fn names_never_leave_the_folder() {
        assert_eq!(join("a/b", "../c").as_deref(), Some("a/c"));
        assert_eq!(join("a", "../../c"), None);
        assert_eq!(join("", "C:/x"), None);
        assert_eq!(join("", "/x"), None);
        assert_eq!(relative("doc", "img/z.png"), "../img/z.png");
    }
}
