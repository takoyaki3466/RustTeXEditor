//! エージェントの編集を、正本に触れずに `.texeditor/temp/` で試し、まとめて反映する。
//!
//! 変えたファイルの内容はハッシュの名前で置き、最後に `state.toml` を1回だけ置き換える。
//! 途中で止まっても、直前の状態が残る。

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::compile::{self, Compile};
use crate::desk::Desk;
use crate::diagnostics::Diagnostic;
use crate::document::{Hunk, hunks};
use crate::elements::{self, Elements};
use crate::gate::{self, Fault};
use crate::operations::{self, Done};
use crate::place::Machine;
use crate::project::{DATA, Project, digest, hex, write_whole};
use crate::template::Library;

const TEMP: &str = "temp";
const STATE: &str = "state.toml";
/// 反映の途中であることの印。残っていれば、次に動いたときに元へ戻す。
const JOURNAL: &str = "commit.toml";
/// ほかの `texed` が終わるのを待つ時間。
const PATIENCE: Duration = Duration::from_secs(5);

#[derive(Debug)]
pub enum Failure {
    /// 検査で止めた。何も書いていない。
    Refused(Vec<Fault>),
    /// 使い方の誤り。
    Usage(String),
    /// 正本が `temp` の始まりから変わった。
    Conflict(Vec<String>),
    /// ほかの `texed` が使っている。
    Busy,
    /// 組めない。
    Build(Fault),
    Io(io::Error),
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// 変えたファイル1つの、前と後のハッシュ。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Changed {
    path: String,
    before: String,
    after: String,
}

/// `do` 1回分。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Step {
    /// 操作の原文。`rebase` でやり直すのに使う。
    ops: String,
    #[serde(default)]
    moved: Vec<(String, String)>,
    #[serde(default)]
    file: Vec<Changed>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct State {
    step: Vec<Step>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Journal {
    file: Vec<Changed>,
}

impl State {
    /// ファイルごとの、正本の始まりと、いまの内容。
    fn files(&self) -> BTreeMap<String, (String, String)> {
        let mut files: BTreeMap<String, (String, String)> = BTreeMap::new();
        for changed in self.step.iter().flat_map(|step| &step.file) {
            files
                .entry(changed.path.clone())
                .and_modify(|(_, now)| now.clone_from(&changed.after))
                .or_insert_with(|| (changed.before.clone(), changed.after.clone()));
        }
        files
    }

    fn moved(&self) -> BTreeMap<String, String> {
        self.step.iter().flat_map(|step| step.moved.clone()).collect()
    }
}

/// 今のフォルダから上へ、文書のフォルダを探す。
pub fn locate(from: &Path) -> Option<PathBuf> {
    from.ancestors().find(|folder| folder.join(DATA).is_dir()).map(Path::to_owned)
}

/// 開いた文書と、その `temp`。持っている間は、ほかの `texed` を待たせる。
pub struct Session {
    pub desk: Desk,
    folder: PathBuf,
    state: State,
    /// 正本が外で変わったファイル。
    conflicts: Vec<String>,
    _lock: File,
}

/// `temp` で変わったもの。
#[derive(Clone, Debug, Default)]
pub struct Status {
    pub rev: String,
    pub steps: usize,
    pub changed: Vec<String>,
    pub removed: usize,
    pub conflicts: Vec<String>,
}

/// 外を指すリンクに置き換えられていたら、その先を書き換えてしまう。
fn real(folder: &Path) -> io::Result<()> {
    match fs::symlink_metadata(folder) {
        Ok(data) if data.is_dir() && !data.file_type().is_symlink() => Ok(()),
        Ok(_) => Err(io::Error::other("作業用のフォルダを使えません")),
        Err(_) => match fs::create_dir(folder) {
            // 同時に動いた `texed` が、先に作っていた。
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
            made => made,
        },
    }
}

pub(crate) fn lock(path: &Path, patience: Duration) -> Result<File, Failure> {
    let file = File::options().create(true).truncate(false).write(true).open(path)?;
    let start = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) if start.elapsed() < patience => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(TryLockError::WouldBlock) => return Err(Failure::Busy),
            Err(TryLockError::Error(error)) => return Err(error.into()),
        }
    }
}

/// 中身が壊れているときの失敗。読み書きそのものの失敗と分ける。
fn broken(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn read_toml<T: for<'a> Deserialize<'a> + Default>(path: &Path) -> io::Result<T> {
    match fs::read_to_string(path) {
        Ok(text) => toml::from_str(&text)
            .map_err(|_| broken("temp の記録が壊れています。reset で捨ててください")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(T::default()),
        Err(error) => Err(error),
    }
}

fn write_toml(path: &Path, value: &impl Serialize) -> io::Result<()> {
    write_whole(path, toml::to_string(value).map_err(io::Error::other)?.as_bytes())
}

/// ハッシュの名前で置く。中身が決まれば名前も決まるので、上書きにはならない。
fn store(folder: &Path, bytes: &[u8]) -> io::Result<String> {
    let name = hex(&digest(bytes));
    let path = folder.join("objects").join(&name);
    // 途中で切れたものが残っていれば、書き直す。
    if !fs::metadata(&path).is_ok_and(|data| data.len() == bytes.len() as u64) {
        fs::create_dir_all(folder.join("objects"))?;
        fs::write(&path, bytes)?;
    }
    Ok(name)
}

fn fetch(folder: &Path, name: &str) -> io::Result<Vec<u8>> {
    let broken = || broken("temp の中身が壊れています。reset で捨ててください");
    if name.len() != 64 || !name.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(broken());
    }
    let bytes =
        fs::read(folder.join("objects").join(name)).map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => broken(),
            _ => error,
        })?;
    if hex(&digest(&bytes)) == name { Ok(bytes) } else { Err(broken()) }
}

/// 記録にある名前が、文書フォルダの外を指していないか。
fn inside(project: &Path, path: &str) -> io::Result<PathBuf> {
    if crate::project::join("", path).as_deref() != Some(path) {
        return Err(io::Error::other("temp の記録が文書フォルダの外を指しています"));
    }
    Ok(project.join(path))
}

/// 反映の途中で止まっていたら、元の内容に戻す。
fn recover(project: &Path, folder: &Path) -> io::Result<()> {
    let path = folder.join(JOURNAL);
    if !path.exists() {
        return Ok(());
    }
    let journal: Journal = read_toml(&path)?;
    for file in &journal.file {
        let target = inside(project, &file.path)?;
        // その後にほかのアプリが変えていたら、触らない。
        if fs::read(&target).is_ok_and(|now| hex(&digest(&now)) == file.after) {
            write_whole(&target, &fetch(folder, &file.before)?)?;
        }
    }
    fs::remove_file(path)
}

impl Session {
    /// `library` はテンプレートの置き場所。
    pub fn open(project: &Path, library: &Library) -> Result<Self, Failure> {
        let mut project = Self::start(project)?;
        recover(&project.0, &project.1)?;
        let folder = project.1.clone();
        let state: State = read_toml(&folder.join(STATE))?;
        let mut opened = Project::open(&project.0)?;
        let files = state.files();
        let disk = |path: &str| opened.disk(path).map(|disk| hex(&disk));
        let conflicts: Vec<String> = files
            .iter()
            .filter(|(path, (base, _))| disk(path).as_ref() != Some(base))
            .map(|(path, _)| path.clone())
            .collect();
        // 反映を終えた直後に止まったもの。もう `temp` は要らない。
        let done = !files.is_empty()
            && files.iter().all(|(path, (_, now))| disk(path).as_ref() == Some(now));
        let (state, conflicts) = if done {
            fs::remove_file(folder.join(STATE))?;
            (State::default(), Vec::new())
        } else {
            for (path, (_, now)) in &files {
                if opened.files.contains_key(path) {
                    opened.overlay(path, &fetch(&folder, now)?)?;
                }
            }
            (state, conflicts)
        };
        let lock = project.2.take().ok_or(Failure::Busy)?;
        Ok(Self { desk: Desk::new(opened, library), folder, state, conflicts, _lock: lock })
    }

    /// いまの本文を組む準備。組むのは時間がかかるので、`temp` のロックを放してから始める。
    pub fn compile(&self, machine: &Machine) -> Result<Compile, Fault> {
        Compile::new(&self.desk, &self.folder, machine)
    }

    /// いまの本文を前に組んでいれば、その記録からわかった問題を使えるようにする。
    pub fn measure(&mut self) {
        if let Some((found, area)) = compile::last(&self.desk, &self.folder) {
            self.desk.measured = found;
            self.desk.area = area;
        }
    }

    /// 作業用のフォルダを用意して、ほかの `texed` を待つ。
    fn start(project: &Path) -> Result<(PathBuf, PathBuf, Option<File>), Failure> {
        let project = crate::project::plain(&project.canonicalize()?);
        if !project.is_dir() {
            return Err(Failure::Usage("文書のフォルダを指定する".into()));
        }
        let folder = project.join(DATA).join(TEMP);
        real(&project.join(DATA))?;
        real(&folder)?;
        let lock = lock(&folder.join("lock"), PATIENCE)?;
        Ok((project, folder, Some(lock)))
    }

    /// `temp` を捨てる。記録が壊れていても使える。
    pub fn reset(project: &Path) -> Result<(), Failure> {
        let (project, folder, _lock) = Self::start(project)?;
        match recover(&project, &folder) {
            // 戻すための控えが壊れていれば、残しておいても使えない。
            Err(error) if error.kind() != io::ErrorKind::InvalidData => return Err(error.into()),
            _ => {}
        }
        clear(&folder)?;
        Ok(())
    }

    pub fn elements(&self) -> Elements {
        Elements::read(&self.desk.project)
    }

    pub fn is_empty(&self) -> bool {
        self.state.step.is_empty()
    }

    /// `temp` の状態を表す名前。文書のどのファイルが変わっても、変わる。
    pub fn draft(&self) -> String {
        format!("{:?}", self.state)
    }

    /// `temp` にたまっている `do` の数。
    pub fn steps(&self) -> usize {
        self.state.step.len()
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    fn whole(&self) -> Result<(), Failure> {
        if self.conflicts.is_empty() {
            Ok(())
        } else {
            Err(Failure::Conflict(self.conflicts.clone()))
        }
    }

    /// 操作をまとめて当てて、通れば `temp` に書く。通らなければ、何も書かない。
    pub fn run(&mut self, text: &str) -> Result<Done, Failure> {
        self.whole()?;
        let ops = operations::parse(text).map_err(Failure::Usage)?;
        let (step, done) = self.attempt(&ops, text, &self.state.moved())?;
        if !step.file.is_empty() {
            self.state.step.push(step);
            write_toml(&self.folder.join(STATE), &self.state)?;
        }
        Ok(done)
    }

    /// 操作を当てて、変わったファイルを置く。`state.toml` にはまだ書かない。
    fn attempt(
        &mut self,
        ops: &[Value],
        text: &str,
        moved: &BTreeMap<String, String>,
    ) -> Result<(Step, Done), Failure> {
        if ops.iter().any(|op| op.get("op").and_then(Value::as_str) == Some("fix")) {
            self.measure();
        }
        let (start, before) = self.desk.survey();
        let bytes = |desk: &Desk, path: &str| -> Result<Vec<u8>, Failure> {
            let document = desk.project.document(path);
            let bytes = document.and_then(|document| document.to_bytes().ok());
            bytes.ok_or_else(|| {
                Failure::Refused(vec![Fault::new("encoding", "この文字コードで書けない").of(path)])
            })
        };
        let mut old = BTreeMap::new();
        for path in self.desk.project.files.keys() {
            let revision = self.desk.project.document(path).map(|document| document.revision());
            old.insert(path.clone(), (revision, bytes(&self.desk, path)?));
        }
        let done = operations::run(&mut self.desk, ops, start, &before, moved)
            .map_err(Failure::Refused)?;
        let mut step = Step { ops: text.to_owned(), moved: done.moved.clone(), file: Vec::new() };
        for (path, (revision, old)) in &old {
            let now = self.desk.project.document(path).map(|document| document.revision());
            if now == *revision {
                continue;
            }
            let new = bytes(&self.desk, path)?;
            if new != *old {
                // 書き終わるのを待つ時間が長いので、2つを同時に書く。
                let folder = &self.folder;
                let (before, after) = std::thread::scope(|scope| {
                    let after = scope.spawn(|| store(folder, &new));
                    let before = store(folder, old);
                    let failed = |_| Err(io::Error::other("temp に書けません"));
                    (before, after.join().unwrap_or_else(failed))
                });
                step.file.push(Changed { path: path.clone(), before: before?, after: after? });
            }
        }
        Ok((step, done))
    }

    /// `do` の単位で戻す。戻した数を返す。
    pub fn undo(&mut self, count: usize) -> Result<usize, Failure> {
        let left = self.state.step.len().saturating_sub(count);
        let undone = self.state.step.len() - left;
        let before = self.state.files();
        self.state.step.truncate(left);
        let after = self.state.files();
        for (path, (base, now)) in &before {
            let target = after.get(path).map_or(base, |(_, now)| now);
            if target != now {
                self.desk.project.overlay(path, &fetch(&self.folder, target)?)?;
            }
        }
        self.desk.refresh();
        if left == 0 {
            clear(&self.folder)?;
        } else {
            write_toml(&self.folder.join(STATE), &self.state)?;
        }
        Ok(undone)
    }

    /// 正本の、いまの内容で開く。
    fn original(&self, library: &Library) -> Result<Desk, Failure> {
        Ok(Desk::open(&self.desk.project.folder, library)?)
    }

    pub fn status(&self, library: &Library) -> Result<Status, Failure> {
        let elements = self.elements();
        let mut status = Status {
            rev: elements.rev.clone(),
            steps: self.state.step.len(),
            conflicts: self.conflicts.clone(),
            ..Status::default()
        };
        if self.is_empty() {
            return Ok(status);
        }
        let original = self.original(library)?;
        let old = Elements::read(&original.project);
        let mut texts: BTreeMap<&str, usize> = BTreeMap::new();
        for element in &old.list {
            *texts.entry(elements::source(&original.project, element)).or_default() += 1;
        }
        for element in &elements.list {
            match texts.get_mut(elements::source(&self.desk.project, element)) {
                Some(count) if *count > 0 => *count -= 1,
                _ => status.changed.push(element.id.clone()),
            }
        }
        let moved = self.state.moved();
        let known: BTreeSet<&str> = elements.list.iter().map(|e| e.id.as_str()).collect();
        let gone = |id: &str| {
            let mut now = id;
            for _ in 0..moved.len() {
                match moved.get(now) {
                    Some(next) if !known.contains(now) => now = next,
                    _ => break,
                }
            }
            !known.contains(now)
        };
        status.removed = old.list.iter().filter(|element| gone(&element.id)).count();
        Ok(status)
    }

    /// 始まりからの差分。
    pub fn diff(&self) -> Result<Vec<(String, Vec<Hunk>)>, Failure> {
        let mut all = Vec::new();
        for (path, (base, _)) in self.state.files() {
            let Some(document) = self.desk.project.document(&path) else { continue };
            let old = document.encoding().decode(&fetch(&self.folder, &base)?).unwrap_or_default();
            all.push((path.clone(), hunks(&old, document.text())));
        }
        Ok(all)
    }

    /// 正本が変わった後に、`temp` の操作を、いまの正本の上でやり直す。
    pub fn rebase(&mut self, library: &Library) -> Result<usize, Failure> {
        let mut desk = self.original(library)?;
        std::mem::swap(&mut desk, &mut self.desk);
        let steps = std::mem::take(&mut self.state.step);
        let mut done: Vec<Step> = Vec::new();
        let mut result = Ok(steps.len());
        for (number, step) in steps.iter().enumerate() {
            let moved = done.iter().flat_map(|step| step.moved.clone()).collect();
            let ops = operations::parse(&step.ops).map_err(Failure::Usage)?;
            // 版は必ず変わっている。1つに決まる ID なら、版がなくても取り違えない。
            let ops: Vec<Value> = ops.into_iter().map(without_revision).collect();
            match self.attempt(&ops, &step.ops, &moved) {
                Ok((step, _)) => done.push(step),
                Err(Failure::Refused(mut faults)) => {
                    for fault in &mut faults {
                        fault.hint = format!("{} 回目の do：{}", number + 1, fault.hint);
                    }
                    result = Err(Failure::Refused(faults));
                    break;
                }
                Err(other) => {
                    result = Err(other);
                    break;
                }
            }
        }
        if result.is_ok() {
            self.state.step = done.into_iter().filter(|step| !step.file.is_empty()).collect();
            self.conflicts.clear();
            if self.state.step.is_empty() {
                clear(&self.folder)?;
            } else {
                write_toml(&self.folder.join(STATE), &self.state)?;
            }
        } else {
            // 何も変えずに、前の状態へ戻す。
            self.state.step = steps;
            self.desk = desk;
        }
        result
    }

    /// 反映してよいか。正本が変わっていないことと、始まりから問題が増えていないことを確かめる。
    pub fn verify(&self, library: &Library) -> Result<Vec<Fault>, Failure> {
        self.whole()?;
        let (before, after) = std::thread::scope(|scope| {
            let after = scope.spawn(|| self.desk.check());
            let before = self.original(library).map(|original| original.check());
            let after = after.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic));
            before.map(|before| (before, after))
        })?;
        let fault = |found: &Diagnostic| Fault {
            i: None,
            code: found.rule.clone(),
            id: found.file.clone(),
            hint: found.message.clone(),
        };
        let added = gate::added(&before, &after);
        let (stops, warnings): (Vec<_>, Vec<_>) =
            added.into_iter().partition(|found| gate::stops(found));
        if stops.is_empty() {
            Ok(warnings.into_iter().map(fault).collect())
        } else {
            Err(Failure::Refused(stops.into_iter().map(fault).collect()))
        }
    }

    /// 正本に反映する。途中で失敗したら、すべて元に戻す。書いたファイルを返す。
    pub fn commit(&mut self, library: &Library) -> Result<Vec<String>, Failure> {
        self.verify(library)?;
        let files = self.state.files();
        if files.values().all(|(base, now)| base == now) {
            // 何も変わらないなら、書かず、履歴にも残さない。
            self.state = State::default();
            clear(&self.folder)?;
            return Ok(Vec::new());
        }
        let mut journal = Journal::default();
        let mut before = Vec::new();
        for (path, (base, now)) in &files {
            let target = inside(&self.desk.project.folder, path)?;
            let disk = fs::read(&target)?;
            // 読んだ後に変わっていないか、書く直前にもう一度見る。
            if hex(&digest(&disk)) != *base {
                return Err(Failure::Conflict(vec![path.clone()]));
            }
            before.push((path.clone(), disk));
            journal.file.push(Changed {
                path: path.clone(),
                before: base.clone(),
                after: now.clone(),
            });
        }
        journal.file.retain(|file| file.before != file.after);
        before.retain(|(path, _)| journal.file.iter().any(|file| file.path == *path));
        for file in &journal.file {
            fetch(&self.folder, &file.before)?;
        }
        write_toml(&self.folder.join(JOURNAL), &journal)?;
        for file in &journal.file {
            let written = inside(&self.desk.project.folder, &file.path)
                .and_then(|target| write_whole(&target, &fetch(&self.folder, &file.after)?));
            if let Err(error) = written {
                recover(&self.desk.project.folder, &self.folder)?;
                return Err(error.into());
            }
        }
        // ここから先で止まっても、反映は済んでいる。
        fs::remove_file(self.folder.join(JOURNAL))?;
        let label = format!("エージェントの編集（{} 回分）", self.state.step.len());
        let recorded = self.desk.project.record(&label, now(), &before);
        self.state = State::default();
        clear(&self.folder)?;
        recorded?;
        Ok(journal.file.into_iter().map(|file| file.path).collect())
    }
}

/// `temp` の記録を消す。組んだものは、次に速く組むために残す。
fn clear(folder: &Path) -> io::Result<()> {
    for name in [STATE, JOURNAL] {
        match fs::remove_file(folder.join(name)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
    }
    let objects = folder.join("objects");
    if objects.is_dir() { fs::remove_dir_all(objects) } else { Ok(()) }
}

fn without_revision(mut op: Value) -> Value {
    if let Some(map) = op.as_object_mut() {
        map.remove("rev");
    }
    op
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs())
}
