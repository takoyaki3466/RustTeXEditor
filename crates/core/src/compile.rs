//! `temp` の本文を組む。画面の写しとは別のフォルダを使い、入力が同じなら前の結果を返す。

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::chart;
use crate::desk::Desk;
use crate::diagnostics::{self, Diagnostic};
use crate::engine::{self, Job, Recipe, RunError, Toolchain};
use crate::gate::Fault;
use crate::live::{self, CopyError};
use crate::place::Machine;
use crate::project::{DATA, Project, hex, write_whole};
use crate::rules::Severity;
use crate::session::{self, Failure};
use crate::texlog;

const LAST: &str = "last.toml";
/// 参照が落ち着くまで、続けて組み直す回数。
const SETTLE: usize = 4;
/// ほかの `texed` が組み終わるのを待つ時間。
const PATIENCE: Duration = Duration::from_secs(120);

/// 前に組んだときの入力と結果。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Last {
    /// 入力すべてのハッシュ。
    key: String,
    /// 本文だけのハッシュ。
    texts: String,
    ok: bool,
}

pub struct Compile {
    job: Job,
    texts: BTreeMap<String, Vec<u8>>,
    tex: Option<PathBuf>,
    /// 写す先。
    folder: PathBuf,
}

#[derive(Clone, Debug)]
pub struct Built {
    pub ok: bool,
    pub pages: Option<usize>,
    /// TeX の記録の場所。
    pub log: PathBuf,
    pub pdf: Option<PathBuf>,
    /// 前の結果をそのまま返した。
    pub reused: bool,
}

fn texts(project: &Project) -> Result<BTreeMap<String, Vec<u8>>, Fault> {
    let bytes = project.files.iter().map(|(path, file)| {
        let bytes = file.document.to_bytes().map_err(|c| {
            Fault::new("encoding", format!("「{c}」は、このファイルの文字コードで書けない"))
                .of(path)
        });
        bytes.map(|bytes| (path.clone(), bytes))
    });
    bytes.collect()
}

fn hash(texts: &BTreeMap<String, Vec<u8>>) -> String {
    let mut hash = Sha256::new();
    for (path, bytes) in texts {
        hash.update(format!("{path}\0{}\0", bytes.len()));
        hash.update(bytes);
    }
    hex(&hash.finalize())
}

fn last_of(folder: &Path) -> Last {
    let text = fs::read_to_string(folder.join(LAST)).unwrap_or_default();
    // 壊れていたら、組み直せばよい。
    toml::from_str(&text).unwrap_or_default()
}

/// 組んだものの場所。
fn made(folder: &Path, root: &str, extension: &str) -> PathBuf {
    let (place, file) = root.rsplit_once('/').unwrap_or(("", root));
    let stem = file.rsplit_once('.').map_or(file, |(stem, _)| stem);
    folder.join(place).join(DATA).join("build").join(format!("{stem}.{extension}"))
}

/// 記録のページ数。長い行は途中で折り返されている。
fn pages(log: &str) -> Option<usize> {
    let rest = log.rsplit_once("Output written on")?.1;
    let line: String = rest.chars().take(600).filter(|c| !matches!(c, '\r' | '\n')).collect();
    let end = line.find(" page")?;
    line[..end].rsplit_once('(')?.1.trim().parse().ok()
}

fn read(path: &Path) -> String {
    fs::read(path).map(|bytes| String::from_utf8_lossy(&bytes).into_owned()).unwrap_or_default()
}

/// 組んだ記録からわかった問題。
pub fn problems(desk: &Desk, log: &Path) -> (Vec<Diagnostic>, Option<chart::Area>) {
    let log = read(log);
    let area = chart::measured(&log);
    let messages = texlog::parse(&log);
    let mut found = diagnostics::from_log(&desk.project, &messages, 0, area);
    found.retain(|problem| problem.severity != Severity::Info);
    (found, area)
}

/// いまの本文が最後に組んだものと同じなら、その記録からわかった問題。
pub fn last(desk: &Desk, temp: &Path) -> Option<(Vec<Diagnostic>, Option<chart::Area>)> {
    let folder = temp.join("build");
    let last = last_of(&folder);
    let same = !last.key.is_empty() && last.texts == hash(&texts(&desk.project).ok()?);
    let log = made(&folder, desk.project.root()?, "log");
    same.then(|| problems(desk, &log))
}

impl Compile {
    /// `temp` は作業用のフォルダ。外部プログラムは、画面で許した文書だけで動く。
    pub fn new(desk: &Desk, temp: &Path, machine: &Machine) -> Result<Self, Fault> {
        let project = &desk.project;
        let root = project.root().ok_or_else(|| Fault::new("root", "最初に読むファイルがない"))?;
        let engine = desk
            .engine()
            .ok_or_else(|| Fault::new("tex", "使う TeX がわからない。画面の設定で選んでもらう"))?;
        let package = desk.package.as_ref();
        let mut recipe = package
            .and_then(|package| package.recipe(Some(&engine)))
            .unwrap_or_else(|| Recipe::new(&engine));
        recipe.shell_escape = machine.allows(&project.folder, package);
        if project.reads_outside() || recipe.environment.values().any(|value| value.contains(".."))
        {
            let hint = "文書フォルダの外を読む文書は、ここでは組めない。画面で組んでもらう";
            return Err(Fault::new("outside", hint));
        }
        let job = Job {
            folder: project.folder.clone(),
            root: root.to_owned(),
            recipe,
            tools: Toolchain::default(),
            quick: true,
        };
        let folder = temp.join("build");
        Ok(Self { job, texts: texts(project)?, tex: machine.tex.clone(), folder })
    }

    /// 組む。`Err` は組み始められなかったとき。TeX のエラーは `Built` の `ok` に出る。
    pub fn run(self) -> Result<Built, Failure> {
        let refuse = |code: &str, hint: String| Failure::Build(Fault::new(code, hint));
        fs::create_dir_all(&self.folder)?;
        let _lock = session::lock(&self.folder.join("lock"), PATIENCE)?;
        let root = &self.job.root;
        let tools = Toolchain::detect(self.tex.as_deref());
        let missing = tools.missing(&self.job.recipe);
        if !missing.is_empty() {
            return Err(refuse("tex", format!("TeX がない：{}", missing.join(" "))));
        }
        let source = &self.job.folder;
        let folder =
            live::copy_to(source, &self.folder, root, &self.texts).map_err(|e| match e {
                CopyError::TooLarge => {
                    refuse("size", "文書フォルダが大きく、写しを作れない".into())
                }
                CopyError::Io(error) => Failure::Io(error),
            })?;
        let own = hash(&self.texts);
        let rest = live::state(source, root)?;
        let engine = tools.get(&self.job.recipe.engine);
        let parts = format!("{own} {} {:?} {engine:?}", hex(&rest), self.job.recipe);
        let key = hex(&Sha256::digest(parts.as_bytes()));
        let (log, pdf) = (made(&folder, root, "log"), made(&folder, root, "pdf"));
        let last = last_of(&self.folder);
        let built = |ok: bool, reused: bool| Built {
            ok,
            pages: pages(&read(&log)),
            pdf: Some(pdf.clone()).filter(|pdf| ok && pdf.is_file()),
            log: log.clone(),
            reused,
        };
        if last.key == key && log.is_file() && (!last.ok || pdf.is_file()) {
            return Ok(built(last.ok, true));
        }
        // 途中で止まったものを、次に使わない。
        match fs::remove_file(self.folder.join(LAST)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
        let job = Job { folder, tools, ..self.job };
        let mut ok = false;
        for _ in 0..SETTLE {
            let outcome = engine::run(&job, &Arc::new(AtomicBool::new(false))).map_err(
                |error| match error {
                    RunError::Io(error) => Failure::Io(error),
                    other => refuse("tex", other.to_string()),
                },
            )?;
            ok = outcome.success();
            if !outcome.unsettled || !ok {
                break;
            }
        }
        let result = built(ok, false);
        let last = Last { key, texts: own, ok };
        let text = toml::to_string(&last).map_err(io::Error::other)?;
        write_whole(&self.folder.join(LAST), text.as_bytes())?;
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_counts_survive_wrapped_lines() {
        let log = "Output written on .texeditor/build/very\nlong.pdf (1\n2 pages, 3000 bytes).\n";
        assert_eq!(pages(log), Some(12));
        assert_eq!(pages("Output written on a.dvi (1 page, 200 bytes)."), Some(1));
        assert_eq!(pages("No pages of output."), None);
    }
}
