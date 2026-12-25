//! 入力の候補。カーソルの前の文字から何を書いているかを読み、文書と同梱の辞書から集める。

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::bibliography;
use crate::document::Document;
use crate::fixes::{Context, protected};
use crate::index::{Index, Problem, Span, is_math};
use crate::lexer::{Kind, Token};
use crate::project::{AssetKind, Project, is_bibliography};
use crate::rules::Action;
use crate::search;
use crate::symbols::{SYMBOLS, is_loaded};
use crate::words::{CLASSES, COMMANDS, ENVIRONMENTS, PACKAGES, Place, STYLES};

/// 入れた後に、カーソルを順に置く場所。
pub const STOP: char = '▮';
/// 一度に出す候補の上限。
const LIMIT: usize = 60;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    /// 打った文字と比べる名前。
    pub name: String,
    pub detail: String,
    /// まだ読み込んでいない、要るパッケージ。
    pub package: Option<String>,
    /// 入れる文字。`STOP` がカーソルを置く場所、改行は `\n`。
    pub insert: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Completion {
    /// 選んだら置き換える範囲。
    pub range: Span,
    /// もう打ってある文字。
    pub typed: String,
    pub items: Vec<Candidate>,
}

/// よく使うものを上にするための、命令や名前の使った回数。
#[derive(Clone, Debug, Default)]
pub struct Usage(HashMap<String, usize>);

impl Usage {
    pub fn of(project: &Project) -> Self {
        let mut counts: HashMap<String, usize> = HashMap::new();
        for path in project.reachable() {
            let (Some(document), Some(index)) = (project.document(&path), project.index(&path))
            else {
                continue;
            };
            let text = document.text();
            for token in index.tokens.iter().filter(|token| token.kind == Kind::Command) {
                let name = &text[token.start + 1..token.end];
                match counts.get_mut(name) {
                    Some(count) => *count += 1,
                    None => _ = counts.insert(name.to_owned(), 1),
                }
            }
            let environments = index.environments.iter().map(|environment| &environment.name);
            let cited = index.references.iter().chain(&index.citations).map(|named| &named.name);
            for name in environments.chain(cited) {
                *counts.entry(name.clone()).or_default() += 1;
            }
        }
        Self(counts)
    }

    fn count(&self, name: &str) -> usize {
        self.0.get(name).copied().unwrap_or(0)
    }
}

/// 書いているもの。
#[derive(Clone, Debug, PartialEq, Eq)]
enum Slot {
    Command,
    /// 命令の引数。`begin` は `\begin` の位置。
    Argument {
        command: String,
        begin: usize,
    },
}

/// 候補を集める必要があるか。その行だけを見る。
pub fn is_wanted(document: &Document, at: usize, forced: bool) -> bool {
    slot(document, at)
        .is_some_and(|(slot, start)| forced || slot != Slot::Command || at > start + 1)
}

/// カーソルの所で書いているものの候補。`forced` は、キーで呼び出したとき。
pub fn complete(
    rules: &Context<'_>,
    file: &str,
    at: usize,
    forced: bool,
    usage: &Usage,
    numbers: &BTreeMap<String, String>,
) -> Option<Completion> {
    let document = rules.project.document(file)?;
    let text = document.text();
    let (slot, start) = slot(document, at)?;
    let typed = &text[start..at];
    if !is_wanted(document, at, forced) {
        return None;
    }
    let fixed = protected(text, rules.profile, rules.facts);
    if fixed.iter().any(|span| span.start < at && at < span.end) {
        return None;
    }
    let index = rules.project.index(file)?;
    let gather = Gather { rules, file, index: &index, usage };
    let (typed, range, all) = match &slot {
        Slot::Command => {
            (typed.trim_start_matches('\\'), start..at, gather.commands(in_math(&index, at)))
        }
        Slot::Argument { command, begin } => {
            // もう閉じてあれば、閉じ括弧の後ろへ進む。
            let rest = &text[at..];
            let closed = rest.starts_with('}');
            let more = rest.starts_with(',');
            let range = start..at + usize::from(closed);
            let close = if more { "" } else { "}" };
            let all = gather.arguments(command, *begin, closed, close, at, numbers)?;
            (typed, range, all)
        }
    };
    let items = ranked(all, typed, usage);
    (!items.is_empty()).then(|| Completion { range, typed: typed.to_owned(), items })
}

/// 前方一致、大文字と小文字だけの違い、途中の一致、説明の一致の順。
fn ranked(all: Vec<Candidate>, typed: &str, usage: &Usage) -> Vec<Candidate> {
    let lower = typed.to_lowercase();
    let mut found: Vec<_> = all
        .into_iter()
        .enumerate()
        .filter_map(|(order, item)| {
            let name = item.name.to_lowercase();
            let rank = if item.name == typed {
                0
            } else if item.name.starts_with(typed) {
                1
            } else if name.starts_with(&lower) {
                2
            } else if name.contains(&lower) {
                3
            } else if item.detail.to_lowercase().contains(&lower) {
                4
            } else {
                return None;
            };
            Some(((rank, Reverse(usage.count(&item.name)), order), item))
        })
        .collect();
    found.sort_by_key(|(key, _)| *key);
    let mut known = BTreeSet::new();
    found.retain(|(_, item)| known.insert(item.name.clone()));
    found.into_iter().map(|(_, item)| item).take(LIMIT).collect()
}

fn slot(document: &Document, at: usize) -> Option<(Slot, usize)> {
    if at > document.text().len() {
        return None;
    }
    let line = document.line_of(at);
    let (start, text) = (document.line_range(line).start, document.line(line));
    let local = at - start;
    let tokens = document.tokens(line);
    let count = tokens.partition_point(|token| (token.end as usize) < local);
    let before = tokens.get(count).filter(|token| (token.start as usize) < local);
    let word = |token: &Token| &text[token.start as usize..token.end as usize];
    if let Some(token) = before {
        match token.kind {
            Kind::Comment => return None,
            Kind::Raw => return None,
            Kind::Command if token.end as usize == local => {
                return Some((Slot::Command, start + token.start as usize));
            }
            Kind::Command => return None,
            Kind::Symbol => {
                // `\` だけを打ったところ。`\\` の後ろでは出さない。
                let only = local == token.start as usize + 1;
                return only.then_some((Slot::Command, start + token.start as usize));
            }
            _ => {}
        }
    }
    // 囲んでいる `{` まで戻る。
    let end = if before.is_some() { count + 1 } else { count };
    let mut depth = 0;
    let open = (0..end.min(tokens.len())).rev().find(|number| match tokens[*number].kind {
        Kind::Close if (tokens[*number].end as usize) <= local => {
            depth += 1;
            false
        }
        Kind::Open if depth == 0 => (tokens[*number].end as usize) <= local,
        Kind::Open => {
            depth -= 1;
            false
        }
        _ => false,
    })?;
    // 名前に使えない文字があれば、引数の名前を書いているのではない。
    let inner = &text[tokens[open].end as usize..local];
    if inner.contains(['\\', '{', '}', '$', '%', '#']) {
        return None;
    }
    let command = owner(tokens, open, word)?;
    let name = word(&tokens[command]).trim_start_matches('\\').to_owned();
    let last = inner.rfind(',').map_or(0, |comma| comma + 1);
    let blank = inner[last..].len() - inner[last..].trim_start().len();
    let begin = start + tokens[command].start as usize;
    let from = start + tokens[open].end as usize + last + blank;
    Some((Slot::Argument { command: name, begin }, from))
}

/// この `{` を引数に持つ命令。前にある引数と `[…]` をとばす。
fn owner<'t>(tokens: &[Token], open: usize, word: impl Fn(&Token) -> &'t str) -> Option<usize> {
    let mut at = open.checked_sub(1)?;
    loop {
        let token = tokens[at];
        let (shut, opens) = match token.kind {
            Kind::Command => return Some(at),
            Kind::Space => {
                at = at.checked_sub(1)?;
                continue;
            }
            Kind::Text if word(&token) == "*" => {
                at = at.checked_sub(1)?;
                continue;
            }
            Kind::BracketClose => (Kind::BracketClose, Kind::BracketOpen),
            Kind::Close => (Kind::Close, Kind::Open),
            _ => return None,
        };
        let mut depth = 0;
        loop {
            if tokens[at].kind == shut {
                depth += 1;
            } else if tokens[at].kind == opens {
                depth -= 1;
            }
            if depth == 0 {
                break;
            }
            at = at.checked_sub(1)?;
        }
        at = at.checked_sub(1)?;
    }
}

/// 数式の中か。書きかけで、まだ閉じていない数式も数える。
fn in_math(index: &Index, at: usize) -> bool {
    let inside = index.math.iter().any(|math| math.span.start < at && at < math.span.end);
    let open = index.problems.iter().any(|problem| {
        let Problem::UnclosedMath(span) = problem else { return false };
        let from = index.tokens.partition_point(|token| token.start < span.start);
        let mut between = index.tokens[from..].iter().take_while(|token| token.start < at);
        span.start < at && !between.any(|token| token.kind == Kind::Paragraph)
    });
    inside || open || index.ancestor(index.environment_at(at.saturating_sub(1)), is_math).is_some()
}

struct Gather<'a> {
    rules: &'a Context<'a>,
    file: &'a str,
    index: &'a Index,
    usage: &'a Usage,
}

impl Gather<'_> {
    fn missing(&self, package: &str) -> Option<String> {
        (!is_loaded(&self.rules.facts.packages, package)).then(|| package.to_owned())
    }

    /// テンプレートが禁じている命令。
    fn forbidden(&self) -> BTreeSet<&str> {
        let rules = self.rules.profile.active(self.rules.facts);
        let names = rules.filter_map(|rule| match &rule.action {
            Action::ForbidCommand { command, .. } => Some(command.as_str()),
            _ => None,
        });
        names.collect()
    }

    fn commands(&self, math: bool) -> Vec<Candidate> {
        let banned = self.forbidden();
        let mut all = self.own(false, math);
        let fits = |place: Place| match place {
            Place::Any => true,
            Place::Text => !math,
            Place::Math => math,
        };
        for word in COMMANDS.iter().filter(|word| fits(word.place)) {
            all.push(Candidate {
                name: word.name.into(),
                detail: word.label.into(),
                package: self.missing(word.package),
                insert: format!("\\{}{}", word.name, stops(word.arguments)),
            });
        }
        if math {
            all.extend(SYMBOLS.iter().map(|symbol| Candidate {
                name: symbol.command.into(),
                detail: if symbol.sign == symbol.command {
                    symbol.label.into()
                } else {
                    format!("{} {}", symbol.sign, symbol.label)
                },
                package: self.missing(symbol.package),
                insert: format!("\\{}", symbol.command),
            }));
        }
        all.retain(|item| !banned.contains(item.name.as_str()));
        all
    }

    /// 文書・スタイル・テンプレートの、独自の命令か環境。
    fn own(&self, environments: bool, math: bool) -> Vec<Candidate> {
        let project = self.rules.project;
        let mut told: BTreeMap<&str, (&str, String)> = BTreeMap::new();
        for rule in self.rules.profile.active(self.rules.facts) {
            let (name, arguments) = match &rule.action {
                Action::Heading { command, .. }
                | Action::Reference { command, .. }
                | Action::Url { command, .. }
                    if !environments =>
                {
                    (command, format!("{{{STOP}}}{STOP}"))
                }
                Action::TextArgument { command, arguments } if !environments => {
                    let count = arguments.iter().max().copied().unwrap_or(1);
                    (command, format!("{}{STOP}", format!("{{{STOP}}}").repeat(count)))
                }
                Action::VerbatimEnvironment { name } if environments => (name, String::new()),
                _ => continue,
            };
            told.entry(name).or_insert((rule.description.as_str(), arguments));
        }
        let mut all = Vec::new();
        for path in project.reachable().into_iter().chain(project.styles()) {
            let (Some(document), Some(index)) = (project.document(&path), project.index(&path))
            else {
                continue;
            };
            for definition in &index.definitions {
                let kind = definition.command.as_str();
                let is_environment =
                    matches!(kind, "newenvironment" | "renewenvironment" | "newtheorem");
                let hidden = definition.name.contains('@') || definition.name.is_empty();
                if is_environment != environments
                    || hidden
                    || kind == "patchcmd"
                    || kind == "DeclareMathOperator" && !math
                {
                    continue;
                }
                let body = &document.text()[definition.name_span.end..definition.span.end];
                let count = if kind == "newtheorem" { 0 } else { parameters(kind, body) };
                let name = definition.name.clone();
                let detail = told
                    .remove(name.as_str())
                    .map(|(description, _)| description.to_owned())
                    .filter(|description| !description.is_empty())
                    // 同梱の辞書にあるものを定義し直しているだけなら、辞書の説明を使う。
                    .or_else(|| known(&name, environments))
                    .unwrap_or_else(|| format!("{path} で定義"));
                let arguments = format!("{{{STOP}}}").repeat(count);
                let insert = if environments {
                    arguments
                } else {
                    let last = if count > 0 { STOP.to_string() } else { String::new() };
                    format!("\\{name}{arguments}{last}")
                };
                all.push(Candidate { name, detail, package: None, insert });
            }
        }
        // 文書の中で定義していないもの（クラスが持つ命令）。
        for (name, (description, arguments)) in told {
            let detail = Some(description.to_owned())
                .filter(|description| !description.is_empty())
                .or_else(|| known(name, environments))
                .unwrap_or_else(|| "テンプレートの命令".into());
            let insert = if environments { String::new() } else { format!("\\{name}{arguments}") };
            all.push(Candidate { name: name.to_owned(), detail, package: None, insert });
        }
        all
    }

    fn arguments(
        &self,
        command: &str,
        begin: usize,
        closed: bool,
        close: &str,
        at: usize,
        numbers: &BTreeMap<String, String>,
    ) -> Option<Vec<Candidate>> {
        let syntax = self.rules.project.syntax();
        let has = |names: &[String]| names.iter().any(|name| name == command);
        let plain = |name: String, detail: String| Candidate {
            insert: format!("{name}{close}"),
            name,
            detail,
            package: None,
        };
        let listed = |list: &[(&str, &str)]| {
            list.iter().map(|(name, label)| plain((*name).into(), (*label).into())).collect()
        };
        Some(match command {
            "begin" => self.environments(begin, closed, at),
            "end" => self
                .index
                .problems
                .iter()
                .rev()
                .filter_map(|problem| match problem {
                    Problem::UnclosedEnvironment { name, span } if span.start < begin => {
                        Some((span.start, name))
                    }
                    _ => None,
                })
                .collect::<BTreeMap<_, _>>()
                .into_values()
                .rev()
                .map(|name| plain(name.clone(), "閉じていない環境".into()))
                .collect(),
            "usepackage" | "RequirePackage" => {
                let mut all = self.assets_ending(".sty", "手元のスタイル", close);
                all.extend(listed(PACKAGES));
                all
            }
            "documentclass" => {
                let mut all = self.assets_ending(".cls", "手元のクラス", close);
                all.extend(listed(CLASSES));
                all
            }
            "bibliographystyle" => listed(STYLES),
            _ if has(&syntax.references) => self.labels(close, numbers),
            _ if command.contains("cite") => self.works(close),
            _ if has(&syntax.images) => self.assets(AssetKind::Image, close),
            "input" | "include" | "subfile" => self.texts(close),
            "lstinputlisting" | "inputminted" | "verbatiminput" => {
                self.assets(AssetKind::Code, close)
            }
            "bibliography" | "addbibresource" => {
                let short = command == "bibliography";
                let books = self.rules.project.files.keys().filter(|path| is_bibliography(path));
                books
                    .map(|path| {
                        let name = self.rules.project.written(path);
                        let name = if short { name.trim_end_matches(".bib").into() } else { name };
                        plain(name, "文献のファイル".into())
                    })
                    .collect()
            }
            _ => return None,
        })
    }

    fn environments(&self, begin: usize, closed: bool, at: usize) -> Vec<Candidate> {
        let math = in_math(self.index, begin);
        let banned = self.forbidden();
        let here = self.index.environments.iter().find(|found| found.span.start == begin);
        let open = |start: usize| {
            self.index.problems.iter().any(|problem| {
                matches!(problem, Problem::UnclosedEnvironment { span, .. } if span.start == start)
            })
        };
        // 名前だけを直しているときは、`\end` を足さない。同じ名前の外側の環境が閉じていなければ、
        // `\end` を取られているだけなので足す。
        let matched = closed
            && here.is_some_and(|here| {
                let mut outer = here.parent;
                let mut stolen = false;
                while let Some(number) = outer {
                    let found = &self.index.environments[number];
                    stolen |= found.name == here.name && open(found.span.start);
                    outer = found.parent;
                }
                !open(begin) && !stolen
            });
        let make = |name: &str, detail: String, package, body: String| Candidate {
            insert: if matched {
                format!("{name}}}")
            } else {
                format!("{name}}}{body}\\end{{{name}}}")
            },
            name: name.to_owned(),
            detail,
            package,
        };
        let mut all: Vec<Candidate> = self
            .own(true, math)
            .into_iter()
            .map(|own| {
                let body = format!("{}\n  {STOP}\n", own.insert);
                make(&own.name, own.detail, None, body)
            })
            .collect();
        for word in ENVIRONMENTS {
            let fits = match word.place {
                Place::Any => true,
                Place::Text => !math,
                Place::Math => math,
            };
            if fits {
                let body = format!("{}\n", stops(word.arguments));
                all.push(make(word.name, word.label.into(), self.missing(word.package), body));
            }
        }
        // 文書で使っている、知らない環境。
        for name in self.usage.0.keys() {
            let used = self.index.environments.iter().any(|environment| {
                environment.name == *name
                    && environment.span.start != begin
                    && !environment.span.contains(&at)
            });
            if used && !all.iter().any(|item| item.name == *name) {
                all.push(make(name, "この文書で使用".into(), None, format!("\n  {STOP}\n")));
            }
        }
        all.retain(|item| !banned.contains(item.name.as_str()));
        all
    }

    /// ラベル。番号と、題か式を添える。
    fn labels(&self, close: &str, numbers: &BTreeMap<String, String>) -> Vec<Candidate> {
        let project = self.rules.project;
        let mut all = Vec::new();
        for path in self.paths() {
            let (Some(document), Some(index)) = (project.document(&path), project.index(&path))
            else {
                continue;
            };
            for label in &index.labels {
                let (kind, title) = described(document.text(), &index, label, project);
                let number = numbers.get(&label.name).map_or("", String::as_str);
                let parts = [format!("{kind}{number}"), title];
                let parts: Vec<_> = parts.into_iter().filter(|part| !part.is_empty()).collect();
                all.push(Candidate {
                    name: label.name.clone(),
                    detail: parts.join(" "),
                    package: None,
                    insert: format!("{}{close}", label.name),
                });
            }
        }
        all
    }

    fn paths(&self) -> Vec<String> {
        let mut paths = self.rules.project.reachable();
        if !paths.iter().any(|path| path == self.file) {
            paths.push(self.file.to_owned());
        }
        paths
    }

    fn works(&self, close: &str) -> Vec<Candidate> {
        let project = self.rules.project;
        let mut found = Vec::new();
        for path in self.paths() {
            let (Some(document), Some(index)) = (project.document(&path), project.index(&path))
            else {
                continue;
            };
            let text = document.text();
            let items = bibliography::items(text, &index);
            found.extend(
                items.into_iter().map(|item| (item.key, bibliography::plain(&text[item.body]))),
            );
        }
        for path in search::files(project).iter().filter(|path| is_bibliography(path)) {
            let records = project.document(path).map(|d| bibliography::records(d.text()));
            let records = records.unwrap_or_default().into_iter();
            found.extend(records.map(|record| (record.key, record.text)));
        }
        let make = |(name, detail): (String, String)| Candidate {
            insert: format!("{name}{close}"),
            name,
            detail,
            package: None,
        };
        found.into_iter().map(make).collect()
    }

    /// ファイル。名前で探し、場所を添える。
    fn assets(&self, kind: AssetKind, close: &str) -> Vec<Candidate> {
        let project = self.rules.project;
        let made = project.root().map(|root| root.trim_end_matches(".tex").to_owned() + ".pdf");
        let found = project.assets.iter().filter(|asset| asset.kind == kind);
        found
            .filter(|asset| Some(&asset.path) != made.as_ref())
            .map(|asset| self.file(&asset.path, project.written(&asset.path), close))
            .collect()
    }

    fn file(&self, path: &str, written: String, close: &str) -> Candidate {
        let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
        let detail =
            if folder.is_empty() { String::new() } else { format!("{folder} フォルダ") };
        Candidate {
            name: name.to_owned(),
            detail,
            package: None,
            insert: format!("{written}{close}"),
        }
    }

    fn texts(&self, close: &str) -> Vec<Candidate> {
        let project = self.rules.project;
        let found = project.files.keys().filter(|path| {
            path.ends_with(".tex") && *path != self.file && Some(path.as_str()) != project.root()
        });
        found
            .map(|path| {
                let written = project.written(path).trim_end_matches(".tex").to_owned();
                self.file(path, written, close)
            })
            .collect()
    }

    fn assets_ending(&self, end: &str, label: &str, close: &str) -> Vec<Candidate> {
        let project = self.rules.project;
        let found = project.files.keys().filter(|path| path.ends_with(end));
        found
            .map(|path| {
                let name = project.written(path).trim_end_matches(end).to_owned();
                let insert = format!("{name}{close}");
                Candidate { name, detail: label.into(), package: None, insert }
            })
            .collect()
    }
}

/// 辞書の引数の書き方を、カーソルを置く場所に直す。`{}` は空の引数。
fn stops(arguments: &str) -> String {
    if arguments.is_empty() || arguments.contains(STOP) {
        return arguments.to_owned();
    }
    format!("{}{STOP}", arguments.replace("{}", &format!("{{{STOP}}}")))
}

fn known(name: &str, environments: bool) -> Option<String> {
    let words = if environments { ENVIRONMENTS } else { COMMANDS };
    words.iter().find(|word| word.name == name).map(|word| word.label.to_owned())
}

/// 定義の書き方から読んだ、必須の引数の数。
fn parameters(kind: &str, body: &str) -> usize {
    let rest = body.trim_start_matches(['}', ' ', '\r', '\n', '\t']);
    match kind {
        "def" | "gdef" | "edef" | "xdef" => {
            rest.split('{').next().map_or(0, |head| head.matches('#').count())
        }
        "NewDocumentCommand" | "RenewDocumentCommand" => {
            let inner = rest.strip_prefix('{').and_then(|rest| rest.split('}').next());
            inner.map_or(0, |inner| inner.matches('m').count())
        }
        "let" | "DeclareMathOperator" => 0,
        _ => {
            let Some((count, rest)) = rest.strip_prefix('[').and_then(|rest| rest.split_once(']'))
            else {
                return 0;
            };
            let count = count.trim().parse::<usize>().unwrap_or(0).min(9);
            // 続けて `[…]` があれば、1つ目は省ける。
            if rest.trim_start().starts_with('[') { count.saturating_sub(1) } else { count }
        }
    }
}

/// ラベルが何に付いているか。種類と、題か式。
fn described(
    text: &str,
    index: &Index,
    label: &crate::index::Named,
    project: &Project,
) -> (&'static str, String) {
    let get = |span: &Span| {
        let text = text.get(span.clone()).unwrap_or("");
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    };
    let syntax = project.syntax();
    let float = index.ancestor(label.environment, |name| {
        syntax.figures.iter().chain(&syntax.tables).any(|known| known == name)
    });
    if let Some(number) = float {
        let table = syntax.tables.contains(&index.environments[number].name);
        let caption = index.captions.iter().find(|call| call.environment == Some(number));
        let title = caption.and_then(|call| call.required(0)).map(|title| get(&title.span));
        return (if table { "表" } else { "図" }, title.unwrap_or_default());
    }
    let math = index
        .math
        .iter()
        .find(|math| math.span.start <= label.span.start && label.span.end <= math.span.end);
    if let Some(math) = math {
        let body = get(&math.body).replace(&get(&label.span), "");
        return ("式", body.trim().to_owned());
    }
    let heading =
        index.headings.iter().rev().find(|heading| heading.span.start <= label.span.start);
    heading.map_or(("", String::new()), |heading| ("節", get(&heading.title)))
}

/// `.aux` に書かれた、ラベルの番号。
pub fn numbers(aux: &str) -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    for line in aux.lines() {
        let Some(rest) = line.strip_prefix("\\newlabel{") else { continue };
        let Some((name, rest)) = rest.split_once("}{{") else { continue };
        let mut depth = 0;
        let end = rest.char_indices().find_map(|(at, c)| match c {
            '{' => {
                depth += 1;
                None
            }
            '}' if depth == 0 => Some(at),
            '}' => {
                depth -= 1;
                None
            }
            _ => None,
        });
        let number = end.map_or("", |end| &rest[..end]);
        if !number.is_empty() && !number.contains('\\') {
            found.insert(name.to_owned(), number.to_owned());
        }
    }
    found
}

/// 入れる文字を、文書の改行と字下げに合わせる。カーソルを置く場所も返す。
pub fn place(insert: &str, indent: &str, newline: &str) -> (String, Vec<usize>) {
    let mut text = String::with_capacity(insert.len());
    let mut stops = Vec::new();
    for c in insert.chars() {
        match c {
            STOP => stops.push(text.len()),
            '\n' => {
                text.push_str(newline);
                text.push_str(indent);
            }
            c => text.push(c),
        }
    }
    (text, stops)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagnostics::facts;
    use crate::project::tests::Folder;
    use crate::rules::{Profile, parse_rules};

    const HEAD: &str = "\\documentclass{article}\n\\newcommand{\\kaku}[2]{#1#2}\n\\newenvironment{waku}{}{}\n\\newtheorem{teiri}{定理}\n\\begin{document}\n";

    /// `▮` をカーソルにして、候補を集める。
    fn at(body: &str, forced: bool, profile: &Profile) -> Option<(Completion, String)> {
        let source = format!("{HEAD}{body}\n\\end{{document}}\n");
        let at = source.find(STOP).expect("カーソルがない");
        let text = source.replacen(STOP, "", 1);
        let folder = Folder::new(&[
            ("main.tex", text.as_bytes()),
            ("chap/two.tex", b"x"),
            ("figures/circuit.png", b"x"),
            ("ref.bib", "@book{knuth84, author={Knuth}, title={The TeXbook}}".as_bytes()),
        ]);
        let project = Project::open(&folder.0.join("main.tex")).unwrap();
        let facts = facts(&project, None);
        let rules =
            Context { project: &project, profile, facts: &facts, original: &|_| None, area: None };
        let numbers = numbers("\\newlabel{fig:a}{{3}{1}}\n\\newlabel{eq:b}{{\\relax }{1}}\n");
        let found = complete(&rules, "main.tex", at, forced, &Usage::of(&project), &numbers)?;
        Some((found, text))
    }

    fn names(body: &str) -> Vec<String> {
        let found = at(body, false, &Profile::default());
        found
            .map(|(found, _)| found.items.into_iter().map(|i| i.name).collect())
            .unwrap_or_default()
    }

    /// `name` を選んだ後の本文。
    fn chosen(body: &str, name: &str) -> String {
        let (found, mut text) = at(body, false, &Profile::default()).expect(body);
        let item = found.items.iter().find(|item| item.name == name).expect(name);
        text.replace_range(found.range, &place(&item.insert, "", "\n").0);
        let end = text.len() - "\n\\end{document}\n".len();
        text[HEAD.len()..end].to_owned()
    }

    #[test]
    fn commands_after_one_letter() {
        assert_eq!(names("\\sec▮")[0], "section");
        assert!(names("\\subs▮").starts_with(&["subsection".into(), "subsubsection".into()]));
        assert!(names("\\▮").is_empty());
        assert!(at("\\▮", true, &Profile::default()).is_some());
        assert!(names("\\\\▮").is_empty());
        assert!(names("a▮").is_empty());
        assert!(names("\\se▮ction").is_empty());
        assert_eq!(chosen("\\sec▮", "section"), "\\section{}");
        assert_eq!(chosen("\\href▮", "href"), "\\href{}{}");
    }

    #[test]
    fn math_only_inside_math() {
        for body in
            ["$\\alp▮$", "$\\alp▮", "\\[\\alp▮", "\\begin{equation}\n\\alp▮\n\\end{equation}"]
        {
            assert_eq!(names(body)[0], "alpha", "{body}");
        }
        for body in ["\\alp▮", "$x$ \\alp▮", "$x\n\n\\alp▮"] {
            assert!(!names(body).contains(&"alpha".into()), "{body}");
        }
        assert!(!names("$\\sec▮$").contains(&"section".into()));
    }

    #[test]
    fn nothing_in_comments_and_code() {
        for body in [
            "% \\sec▮",
            "\\begin{verbatim}\n\\sec▮\n\\end{verbatim}",
            "\\begin{lstlisting}\n\\sec▮\n\\end{lstlisting}",
            "\\verb|\\sec▮|",
            "\\url{\\sec▮}",
        ] {
            assert!(names(body).is_empty(), "{body}");
        }
        let rule = "[[rule]]\nid = \"a\"\naction = \"protect_region\"\nfrom = \"KEEP\"\nto = \"DONE\"\nbasis = \"confirmed\"\nstatus = \"verified\"\n[[rule]]\nid = \"b\"\naction = \"forbid_command\"\ncommand = \"textbf\"\nbasis = \"confirmed\"\nstatus = \"verified\"\n[[rule]]\nid = \"c\"\naction = \"heading\"\ncommand = \"kadai\"\nlevel = 2\ndescription = \"課題の見出し\"\nbasis = \"confirmed\"\nstatus = \"verified\"\n";
        let mut issues = Vec::new();
        let profile = Profile { rules: parse_rules(rule, "a", &mut issues), ..Profile::default() };
        assert_eq!(issues, []);
        assert!(at("% KEEP\n\\sec▮\n% DONE", false, &profile).is_none());
        assert!(at("% KEEP\n% DONE\n\\sec▮", false, &profile).is_some());
        let (found, _) = at("\\text▮", false, &profile).unwrap();
        assert!(!found.items.iter().any(|item| item.name == "textbf"));
        let (found, _) = at("\\kad▮", false, &profile).unwrap();
        assert_eq!((&*found.items[0].name, &*found.items[0].detail), ("kadai", "課題の見出し"));
    }

    #[test]
    fn own_definitions() {
        assert_eq!(chosen("\\kak▮", "kaku"), "\\kaku{}{}");
        assert!(names("\\begin{wak▮").contains(&"waku".into()));
        assert!(names("\\begin{tei▮").contains(&"teiri".into()));
        assert_eq!(parameters("newcommand", "}[2][x]{#1}"), 1);
        assert_eq!(parameters("def", "#1#2{#1}"), 2);
        assert_eq!(parameters("NewDocumentCommand", "}{o m m}{x}"), 2);
    }

    #[test]
    fn environments_bring_their_end() {
        let made = "\\begin{equation}\n  \n\\end{equation}";
        assert_eq!(chosen("\\begin{equ▮", "equation"), made);
        assert_eq!(chosen("\\begin{equ▮}", "equation"), made);
        // 名前だけを直すときは、足さない。
        assert_eq!(
            chosen("\\begin{gat▮}\nx\n\\end{equation}\\end{gat}", "gather"),
            "\\begin{gather}\nx\n\\end{equation}\\end{gat}"
        );
        // 同じ名前の外側の `\end` を取っているときは、足す。
        let nested = chosen("\\begin{itemize}\n\\begin{itemize▮}\n\\end{itemize}", "itemize");
        assert_eq!(nested.matches("\\end{itemize}").count(), 2);
        // 書きかけの `\end{` は外側の終わりも読めなくするので、内側から順に出す。
        assert_eq!(names("\\begin{center}\n\\end{▮")[0], "center");
        assert!(names("$\\begin{pma▮$").contains(&"pmatrix".into()));
        assert!(!names("\\begin{pma▮").contains(&"pmatrix".into()));
    }

    #[test]
    fn labels_works_and_files() {
        let body = "\\begin{figure}\\caption{回路}\\label{fig:a}\\end{figure}\n\\begin{equation}x=1\\label{eq:b}\\end{equation}\n";
        let (found, _) = at(&format!("{body}\\ref{{▮}}"), false, &Profile::default()).unwrap();
        let shown: Vec<_> = found.items.iter().map(|i| (&*i.name, &*i.detail)).collect();
        assert_eq!(shown, [("fig:a", "図3 回路"), ("eq:b", "式 x=1")]);
        assert_eq!(
            chosen(&format!("{body}\\ref{{fi▮}}後"), "fig:a"),
            format!("{body}\\ref{{fig:a}}後")
        );
        // 題の文字でも探せる。
        assert_eq!(names(&format!("{body}\\ref{{回▮")), ["fig:a"]);
        let list = "\\begin{thebibliography}{9}\\bibitem{abc} 著者，題\\end{thebibliography}";
        assert_eq!(names(&format!("\\cite{{a▮}}{list}")), ["abc"]);
        assert_eq!(names(&format!("\\cite[1]{{abc,▮}}{list}")), ["abc"]);
        assert_eq!(names("\\cite{kn▮}\\bibliography{ref}"), ["knuth84"]);
        assert_eq!(names("\\bibliography{▮}"), ["ref"]);
        assert_eq!(
            chosen("\\includegraphics[width=1cm]{cir▮", "circuit.png"),
            "\\includegraphics[width=1cm]{figures/circuit.png}"
        );
        assert_eq!(chosen("\\input{▮", "two.tex"), "\\input{chap/two}");
        assert_eq!(names("\\usepackage{tik▮")[0], "tikz");
        assert!(names("\\textbf{a▮}").is_empty());
    }

    #[test]
    fn missing_packages_are_told() {
        let (found, _) = at("$\\dfr▮$", false, &Profile::default()).unwrap();
        assert_eq!(found.items[0].package.as_deref(), Some("amsmath"));
        let (found, _) = at("$\\fra▮$", false, &Profile::default()).unwrap();
        assert_eq!(found.items[0].package, None);
    }

    #[test]
    fn stops_follow_the_indent() {
        let (text, stops) = place("a{▮}\n  ▮\n", "    ", "\r\n");
        assert_eq!(text, "a{}\r\n      \r\n    ");
        assert_eq!(stops, [2, 11]);
    }
}
