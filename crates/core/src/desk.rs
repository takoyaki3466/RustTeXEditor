//! 画面なしで開いた文書。テンプレートの規則と、文書のようすを一緒に持つ。

use std::collections::BTreeMap;
use std::io;
use std::path::Path;
use std::sync::OnceLock;

use crate::chart;
use crate::diagnostics::{self, Diagnostic};
use crate::elements::Elements;
use crate::engine;
use crate::fixes::Context;
use crate::place;
use crate::project::Project;
use crate::punctuation;
use crate::rules::{Facts, Profile, Punctuation};
use crate::template::{Library, Package};

pub struct Desk {
    pub project: Project,
    pub package: Option<Package>,
    pub profile: Profile,
    pub facts: Facts,
    /// いまの本文を組んだ記録からわかった問題。まだ組んでいなければ空。
    pub measured: Vec<Diagnostic>,
    /// 組んだ記録からわかった、本文の広さ。
    pub area: Option<chart::Area>,
    /// テンプレートの原本の本文。変更禁止の部分と比べる。
    originals: BTreeMap<String, String>,
    /// 文書で多く使っている句読点。
    used: OnceLock<Option<Punctuation>>,
}

impl Desk {
    pub fn open(path: &Path, library: &Library) -> io::Result<Self> {
        Ok(Self::new(Project::open(path)?, library))
    }

    pub fn new(project: Project, library: &Library) -> Self {
        let package = project.settings.template.as_deref().and_then(|key| library.find(key));
        let profile = package.as_ref().map(|p| library.profile(p)).unwrap_or_default();
        let mut originals = BTreeMap::new();
        if let Some(package) = &package {
            for (path, file) in &project.files {
                let bytes = std::fs::read(package.original_of(path));
                if let Some(text) = bytes.ok().and_then(|b| file.document.encoding().decode(&b)) {
                    originals.insert(path.clone(), text);
                }
            }
        }
        let mut desk = Self {
            project,
            package,
            profile,
            facts: Facts::default(),
            measured: Vec::new(),
            area: None,
            originals,
            used: OnceLock::new(),
        };
        desk.refresh();
        desk
    }

    /// 本文が変わった後に、索引と文書のようすを合わせる。
    pub fn refresh(&mut self) {
        self.project.refresh();
        let engine = self.project.settings.engine.clone();
        let first = self.package.as_ref().and_then(|p| p.manifest.engines.first().cloned());
        self.facts = diagnostics::facts(&self.project, engine.or(first).as_deref());
        self.project.set_syntax(self.profile.syntax(&self.facts));
    }

    pub fn with_rules<T>(&self, run: impl FnOnce(&Context<'_>) -> T) -> T {
        let original = |path: &str| self.originals.get(path).cloned();
        run(&Context {
            project: &self.project,
            profile: &self.profile,
            facts: &self.facts,
            original: &original,
            area: self.area,
        })
    }

    /// コンパイルせずにわかる問題。
    pub fn check(&self) -> Vec<Diagnostic> {
        let mut found = diagnostics::check(&self.project, &self.profile, &self.facts);
        found.extend(chart::check(&self.project, None));
        found.extend(self.with_rules(|rules| rules.check_protected()));
        found
    }

    /// 要素の一覧と、いまの問題。長い文書では、どちらも時間がかかるので同時に調べる。
    pub fn survey(&self) -> (Elements, Vec<Diagnostic>) {
        std::thread::scope(|scope| {
            let found = scope.spawn(|| self.check());
            let elements = Elements::read(&self.project);
            let found = found.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic));
            (elements, found)
        })
    }

    /// 使うエンジン。文書の設定、テンプレート、ソースからの推定の順。
    pub fn engine(&self) -> Option<String> {
        let guess = || {
            let text = self.project.document(self.project.root()?)?.text();
            engine::guess(text).map(str::to_owned)
        };
        let package = self.package.as_ref().and_then(|p| p.manifest.engines.first().cloned());
        self.project.settings.engine.clone().or(package).or_else(guess)
    }

    pub fn punctuation(&self) -> Option<Punctuation> {
        let chosen = self.project.settings.punctuation.as_deref();
        place::punctuation(&self.profile, &self.facts, chosen).or_else(|| {
            // どちらかにそろえることだけを決めたテンプレートでは、文書に合わせる。
            self.profile.punctuation(&self.facts)?;
            *self.used.get_or_init(|| punctuation::used(&self.project))
        })
    }

    /// どのファイルにもあるラベル。
    pub fn labels(&self) -> Vec<String> {
        let indexes = self.project.files.keys().filter_map(|path| self.project.index(path));
        indexes.flat_map(|i| i.labels.iter().map(|l| l.name.clone()).collect::<Vec<_>>()).collect()
    }
}
