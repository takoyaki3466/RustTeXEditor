//! 文書を、見出し・段落・図・表などの要素に分け、行番号に頼らない ID を付ける。
//!
//! ラベルのあるものはラベルが ID になる。ないものは中身のハッシュなので、中身が変われば一致しなくなる。

use std::collections::{BTreeMap, HashMap};

use crate::bibliography;
use crate::code;
use crate::figure::{self, Content};
use crate::flow;
use crate::index::{Index, MathKind, Span, is_code, is_math, is_tabular};
use crate::lexer::Kind as Lexeme;
use crate::project::{Project, RelationKind, digest, is_bibliography, is_style};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Heading,
    Paragraph,
    Figure,
    Table,
    Code,
    Equation,
    Flow,
    List,
    Work,
    /// 知らない環境や、`\maketitle` のような命令だけの段落。中を解釈しない。
    Other,
}

impl Kind {
    pub const ALL: [Self; 10] = [
        Self::Heading,
        Self::Paragraph,
        Self::Figure,
        Self::Table,
        Self::Code,
        Self::Equation,
        Self::Flow,
        Self::List,
        Self::Work,
        Self::Other,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Heading => "h",
            Self::Paragraph => "p",
            Self::Figure => "fig",
            Self::Table => "tab",
            Self::Code => "code",
            Self::Equation => "eq",
            Self::Flow => "flow",
            Self::List => "list",
            Self::Work => "bib",
            Self::Other => "x",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }

    /// ハッシュの ID の、最初の1文字。
    fn letter(self) -> char {
        match self {
            Self::Heading => 'h',
            Self::Paragraph => 'p',
            Self::Figure => 'f',
            Self::Table => 't',
            Self::Code => 'c',
            Self::Equation => 'e',
            Self::Flow => 'w',
            Self::List => 'l',
            Self::Work => 'b',
            Self::Other => 'x',
        }
    }

    /// 図か表。
    pub fn is_float(self) -> bool {
        matches!(self, Self::Figure | Self::Table | Self::Code | Self::Flow)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Element {
    pub id: String,
    pub kind: Kind,
    pub file: String,
    /// 見出しは、命令とラベルだけ。中身は `section` で調べる。
    pub span: Span,
    pub label: Option<String>,
    /// 見出しの階層。
    pub level: Option<u8>,
    /// 索引の中の環境の番号。
    pub environment: Option<usize>,
    /// 同じ中身がほかになく、ID だけで決まる。
    pub unique: bool,
    /// 属する見出しの番号。
    pub parent: Option<usize>,
}

/// 文書全体の要素。読み込む順に並ぶ。
#[derive(Clone, Debug, Default)]
pub struct Elements {
    pub list: Vec<Element>,
    /// 文書全体の版。
    pub rev: String,
}

const LETTERS: &[u8; 32] = b"0123456789abcdefghjkmnpqrstvwxyz";

/// 短い名前にしたハッシュ。
pub fn short(parts: &[&str], length: usize) -> String {
    let mut all = Vec::new();
    for part in parts {
        // 改行の種類が違っても、同じものとして数える。
        all.extend(part.bytes().filter(|byte| *byte != b'\r'));
        all.push(0);
    }
    digest(&all)[..length].iter().map(|byte| LETTERS[usize::from(byte % 32)] as char).collect()
}

const HASH: usize = 5;

/// 中に段落や図があるとみなして、中まで分ける環境。
const CONTAINERS: &[&str] = &["abstract", "multicols", "multicols*", "spacing", "appendices"];

struct Splitter<'a> {
    text: &'a str,
    index: &'a Index,
    project: &'a Project,
    file: &'a str,
    /// 始まりの位置から、まとまりを引く。
    blocks: HashMap<usize, Block>,
    found: Vec<Element>,
}

#[derive(Clone, Copy)]
enum Block {
    Heading(usize),
    Environment(usize),
    Math(usize),
    Code(usize),
}

impl Splitter<'_> {
    fn push(&mut self, kind: Kind, span: Span) -> &mut Element {
        self.found.push(Element {
            id: String::new(),
            kind,
            file: self.file.to_owned(),
            span,
            label: None,
            level: None,
            environment: None,
            unique: true,
            parent: None,
        });
        self.found.last_mut().expect("いま入れたばかり")
    }

    fn token_at(&self, at: usize) -> usize {
        self.index.tokens.partition_point(|token| token.start < at)
    }

    /// `span` を、上から順に分ける。
    fn region(&mut self, span: Span) {
        let mut chunk: Option<Span> = None;
        let mut at = self.token_at(span.start);
        while let Some(token) = self.index.tokens.get(at).copied().filter(|t| t.start < span.end) {
            if let Some(block) = self.blocks.get(&token.start).copied() {
                self.flush(&mut chunk);
                let end = self.block(block);
                at = self.token_at(end).max(at + 1);
                continue;
            }
            match token.kind {
                Lexeme::Paragraph => self.flush(&mut chunk),
                Lexeme::Space | Lexeme::Comment => {}
                _ => {
                    let mut end = token.end;
                    if token.kind == Lexeme::Open
                        && let Some(mate) = self.index.mate(at)
                    {
                        end = self.index.tokens[mate].end;
                        at = mate;
                    }
                    let start = chunk.map_or(token.start, |chunk| chunk.start);
                    chunk = Some(start..end);
                }
            }
            at += 1;
        }
        self.flush(&mut chunk);
    }

    fn flush(&mut self, chunk: &mut Option<Span>) {
        if let Some(span) = chunk.take() {
            let kind = if self.is_prose(&span) { Kind::Paragraph } else { Kind::Other };
            self.push(kind, span);
        }
    }

    /// 文字か数式を含むか。命令とその引数だけなら、段落ではない。
    fn is_prose(&self, span: &Span) -> bool {
        let texts = &self.project.syntax().text_arguments;
        let mut at = self.token_at(span.start);
        while let Some(token) = self.index.tokens.get(at).filter(|token| token.start < span.end) {
            match token.kind {
                Lexeme::Text | Lexeme::Raw | Lexeme::Dollar | Lexeme::DoubleDollar => return true,
                Lexeme::Symbol if &self.text[token.span()] == "\\(" => return true,
                Lexeme::Open => {
                    let inside = self.index.mate(at).map(|mate| self.index.tokens[mate].start);
                    if inside.is_some_and(|end| self.is_prose(&(token.end..end))) {
                        return true;
                    }
                    at = self.index.mate(at).unwrap_or(at);
                }
                Lexeme::Command => {
                    let name = &self.text[token.start + 1..token.end];
                    let known = self.project.syntax();
                    if texts.contains_key(name)
                        || known.references.iter().any(|reference| reference == name)
                        || name == "cite"
                    {
                        return true;
                    }
                    let (_, next) = self.index.arguments(self.text, at, 9);
                    at = next - 1;
                }
                _ => {}
            }
            at += 1;
        }
        false
    }

    /// 1つのまとまりを入れて、その終わりを返す。
    fn block(&mut self, block: Block) -> usize {
        match block {
            Block::Heading(number) => {
                let heading = &self.index.headings[number];
                let next = self.index.skip_blank(self.token_at(heading.span.end));
                let label = self.index.tokens.get(next).and_then(|token| {
                    self.index.labels.iter().find(|label| label.span.start == token.start)
                });
                let end = label.map_or(heading.span.end, |label| label.span.end);
                let (level, name) = (heading.level, label.map(|label| label.name.clone()));
                let element = self.push(Kind::Heading, heading.span.start..end);
                element.level = Some(level);
                element.label = name;
                end
            }
            Block::Math(number) => {
                let span = self.index.math[number].span.clone();
                let end = span.end;
                self.push(Kind::Equation, span);
                end
            }
            Block::Code(number) => {
                let call = &self.index.inputs[number];
                let option = call.optional().map_or("", |option| &self.text[option.span.clone()]);
                let (span, label) = (call.span.clone(), listing_label(option));
                let end = span.end;
                self.push(Kind::Code, span).label = label;
                end
            }
            Block::Environment(number) => self.environment(number),
        }
    }

    fn environment(&mut self, number: usize) -> usize {
        let environment = &self.index.environments[number];
        let (name, span) = (environment.name.as_str(), environment.span.clone());
        let end = span.end;
        if CONTAINERS.contains(&name) {
            self.region(environment.body.clone());
            return end;
        }
        if name == "thebibliography" {
            for item in bibliography::items(self.text, self.index) {
                self.push(Kind::Work, item.span).label = Some(item.key);
            }
            return end;
        }
        let syntax = self.project.syntax();
        let has = |names: &[String]| names.iter().any(|known| known == name);
        let drawn = || {
            self.index
                .environments
                .iter()
                .filter(|e| e.name == "tikzpicture")
                .filter(|e| span.start <= e.span.start && e.span.end <= span.end)
                .find_map(|e| flow::locate(self.text, &e.span))
        };
        let mut start = span.start;
        let kind = if has(&syntax.figures) {
            match figure::content(self.index, environment) {
                Content::Code => Kind::Code,
                Content::Drawing if drawn().is_some() => Kind::Flow,
                _ => Kind::Figure,
            }
        } else if has(&syntax.tables) || is_tabular(name) {
            Kind::Table
        } else if is_code(name) || syntax.verbatim.0.iter().any(|known| &**known == name) {
            start = code::start_with_mark(self.text, start);
            Kind::Code
        } else if is_math(name) {
            Kind::Equation
        } else if matches!(name, "itemize" | "enumerate" | "description") {
            Kind::List
        } else if name == "tikzpicture"
            && let Some(own) = drawn()
        {
            start = own.start;
            Kind::Flow
        } else {
            Kind::Other
        };
        let option = environment.arguments.iter().find(|argument| argument.optional);
        let option = option.map_or("", |option| &self.text[option.span.clone()]);
        let label = self
            .index
            .labels
            .iter()
            .find(|label| label.environment == Some(number))
            .map(|label| label.name.clone())
            .or_else(|| is_code(name).then(|| listing_label(option)).flatten());
        let element = self.push(kind, start..end);
        element.environment = Some(number);
        element.label = label;
        end
    }
}

/// `label=…` の指定。
fn listing_label(option: &str) -> Option<String> {
    let label = option.split(',').find_map(|part| part.trim().strip_prefix("label="))?;
    Some(label.trim_matches(['{', '}']).to_owned())
}

/// 1つのファイルの要素。ID はまだ付けない。
pub fn split(project: &Project, file: &str) -> Vec<Element> {
    let (Some(document), Some(index)) = (project.document(file), project.index(file)) else {
        return Vec::new();
    };
    let text = document.text();
    let mut blocks = HashMap::new();
    for (number, call) in index.inputs.iter().enumerate() {
        let line = text[..call.span.start].rfind('\n').map_or(0, |at| at + 1);
        if matches!(call.name.as_str(), "lstinputlisting" | "inputminted" | "verbatiminput")
            && text[line..call.span.start].trim().is_empty()
        {
            blocks.insert(call.span.start, Block::Code(number));
        }
    }
    for (number, math) in index.math.iter().enumerate() {
        if math.kind == MathKind::Display {
            blocks.insert(math.span.start, Block::Math(number));
        }
    }
    for (number, environment) in index.environments.iter().enumerate() {
        if environment.name != "math" {
            blocks.insert(environment.span.start, Block::Environment(number));
        }
    }
    for (number, heading) in index.headings.iter().enumerate() {
        blocks.insert(heading.span.start, Block::Heading(number));
    }
    let mut splitter = Splitter { text, index: &index, project, file, blocks, found: Vec::new() };
    splitter.region(index.body(text.len()));
    splitter.found
}

/// 読み込む `.tex`。ルート文書が決まっていなければ、すべて。
fn files(project: &Project) -> Vec<String> {
    let files = project.reachable();
    if !files.is_empty() {
        return files;
    }
    let all = project.files.keys();
    all.filter(|path| !is_style(path) && !is_bibliography(path)).cloned().collect()
}

impl Elements {
    pub fn read(project: &Project) -> Self {
        let files = files(project);
        let mut parts: BTreeMap<&str, Vec<Element>> =
            files.iter().map(|file| (file.as_str(), split(project, file))).collect();
        let mut list = Vec::new();
        for file in &files {
            flatten(project, file, &mut parts, &mut list);
        }
        let mut found = Self { list, rev: revision(project, &files) };
        found.nest();
        found.name(project);
        found
    }

    /// 属する見出しを決める。
    fn nest(&mut self) {
        let mut open: Vec<(u8, usize)> = Vec::new();
        for number in 0..self.list.len() {
            if let Some(level) = self.list[number].level {
                while open.last().is_some_and(|(upper, _)| *upper >= level) {
                    open.pop();
                }
            }
            self.list[number].parent = open.last().map(|(_, heading)| *heading);
            if let Some(level) = self.list[number].level {
                open.push((level, number));
            }
        }
    }

    /// ID を付ける。同じ中身が並んでいれば、前後の要素も混ぜる。
    fn name(&mut self, project: &Project) {
        let texts: Vec<&str> = self.list.iter().map(|element| source(project, element)).collect();
        let around = |number: usize| {
            let near = |at: Option<usize>| at.and_then(|at| texts.get(at)).copied().unwrap_or("");
            [texts[number], near(number.checked_sub(1)), near(Some(number + 1))]
        };
        let mut names: Vec<String> = self
            .list
            .iter()
            .zip(&texts)
            .map(|(element, text)| match &element.label {
                Some(label) => label.clone(),
                None => format!("{}{}", element.kind.letter(), short(&[text], HASH)),
            })
            .collect();
        let mut counts: HashMap<String, usize> = HashMap::new();
        for name in &names {
            *counts.entry(name.clone()).or_default() += 1;
        }
        for (number, name) in names.iter_mut().enumerate() {
            if counts[name.as_str()] < 2 {
                continue;
            }
            let element = &self.list[number];
            if element.kind == Kind::Work {
                // 文献の名前とラベルは、同じでもよい。
                *name = format!("bib:{name}");
            } else if element.label.is_none() {
                *name = format!("{}{}", element.kind.letter(), short(&around(number), HASH));
            }
        }
        counts.clear();
        for name in &names {
            *counts.entry(name.clone()).or_default() += 1;
        }
        let mut seen: HashMap<String, usize> = HashMap::new();
        for (element, name) in self.list.iter_mut().zip(names) {
            element.unique = counts[&name] == 1;
            let nth = seen.entry(name.clone()).or_default();
            *nth += 1;
            element.id = if element.unique { name } else { format!("{name}~{nth}") };
        }
    }

    /// ID かラベルで探す。図の中のラベルなら、それを含む要素を返す。
    pub fn find(&self, project: &Project, id: &str) -> Option<usize> {
        let exact = self.list.iter().position(|element| element.id == id);
        exact
            .or_else(|| {
                let key = id.strip_prefix("bib:");
                self.list.iter().position(|element| {
                    element.kind == Kind::Work && element.unique && element.label.as_deref() == key
                })
            })
            .or_else(|| {
                let mut found = self.list.iter().enumerate().filter(|(_, element)| {
                    element.environment.is_some()
                        && project.index(&element.file).is_some_and(|index| {
                            index.labels.iter().any(|label| {
                                label.name == id
                                    && element.span.start <= label.span.start
                                    && label.span.end <= element.span.end
                            })
                        })
                });
                let first = found.next()?.0;
                found.next().is_none().then_some(first)
            })
    }
}

/// 見出しの中身を含む範囲。参考文献と付録は含めない。
pub fn section_span(project: &Project, parts: &[Element], heading: usize) -> Span {
    let first = &parts[heading];
    let level = first.level.unwrap_or(0);
    let mut end = first.span.end;
    for element in &parts[heading + 1..] {
        let text = source(project, element);
        let stops = ["\\bibliography", "\\printbibliography", "\\appendix", "\\backmatter"];
        if element.level.is_some_and(|next| next <= level)
            || element.kind == Kind::Work
            || element.kind == Kind::Other && stops.iter().any(|stop| text.starts_with(stop))
        {
            break;
        }
        end = element.span.end;
    }
    first.span.start..end
}

/// `\input` の所に、読み込むファイルの要素を挟む。
fn flatten(
    project: &Project,
    file: &str,
    parts: &mut BTreeMap<&str, Vec<Element>>,
    list: &mut Vec<Element>,
) {
    let Some(own) = parts.remove(file) else { return };
    let mut inputs = project
        .relations_of(file)
        .into_iter()
        .filter(|relation| relation.kind == RelationKind::Tex)
        .peekable();
    for element in own {
        let end = element.span.end;
        list.push(element);
        while let Some(input) = inputs.next_if(|input| input.span.start < end) {
            if let Some(target) = &input.target {
                flatten(project, target, parts, list);
            }
        }
    }
    for input in inputs {
        if let Some(target) = &input.target {
            flatten(project, target, parts, list);
        }
    }
}

/// 要素のソース。
pub fn source<'a>(project: &'a Project, element: &Element) -> &'a str {
    project
        .document(&element.file)
        .and_then(|document| document.text().get(element.span.clone()))
        .unwrap_or_default()
}

/// 文書全体の版。どれか1つのファイルでも変われば変わる。
fn revision(project: &Project, files: &[String]) -> String {
    let parts: Vec<&str> = files
        .iter()
        .flat_map(|file| [file.as_str(), project.document(file).map_or("", |d| d.text())])
        .collect();
    short(&parts, 6)
}

/// 一覧に出す、短い見出し。
pub fn title(project: &Project, element: &Element, limit: usize) -> String {
    let text = source(project, element);
    let caption = || {
        let index = project.index(&element.file)?;
        let caption = index
            .captions
            .iter()
            .find(|c| element.span.start <= c.span.start && c.span.end <= element.span.end)?;
        let all = project.document(&element.file)?.text();
        Some(bibliography::plain(&all[caption.required(0)?.span.clone()]))
    };
    let full = match element.kind {
        Kind::Heading => {
            let index = project.index(&element.file);
            let heading = index.as_ref().and_then(|index| {
                index.headings.iter().find(|h| h.span.start == element.span.start)
            });
            let all = project.document(&element.file).map_or("", |document| document.text());
            heading
                .map_or(String::new(), |heading| bibliography::plain(&all[heading.title.clone()]))
        }
        kind if kind.is_float() => match caption().filter(|text| !text.is_empty()) {
            Some(caption) => caption,
            None => text.split_whitespace().collect::<Vec<_>>().join(" "),
        },
        Kind::Work => {
            let body = text.split_once('}').map_or(text, |(_, body)| body);
            bibliography::plain(body)
        }
        Kind::Paragraph | Kind::List => {
            let text = text.replace("\\item", "・");
            let inner = text.strip_prefix("\\begin{").and_then(|rest| rest.split_once('}'));
            bibliography::plain(inner.map_or(text.as_str(), |(_, rest)| rest))
        }
        _ => text.split_whitespace().collect::<Vec<_>>().join(" "),
    };
    if full.chars().count() <= limit {
        return full;
    }
    full.chars().take(limit).chain(['…']).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::tests::Folder;

    fn open(files: &[(&str, &str)]) -> (Folder, Project) {
        let files: Vec<_> = files.iter().map(|(path, text)| (*path, text.as_bytes())).collect();
        let folder = Folder::new(&files);
        let project = Project::open(&folder.0).unwrap();
        (folder, project)
    }

    const TEXT: &str = "\\documentclass{article}\n\\begin{document}\n\\maketitle\n\
        \\section{目的}\\label{sec:a}\n最初の段落 $x$。\n続き。\n\n% 注釈だけ\n\n\
        次の段落\\footnote{中\n\n空行}。\n\\begin{equation}\nx\n\\end{equation}\nここで $x$ は数。\n\n\
        \\subsection{細目}\n\\begin{figure}\n\\caption{図 A}\\label{fig:a}\n\\end{figure}\n\
        \\begin{itemize}\n\\item あ\n\\end{itemize}\n\\input{sub}\n\
        \\section{終わり}\n同じ\n\n\\newpage\n\n同じ\n\n\\newpage\n\n同じ\n\n\\newpage\n\n\
        \\begin{thebibliography}{9}\n\\bibitem{a} 本\n\\end{thebibliography}\n\\end{document}\n";

    fn kinds(elements: &Elements) -> String {
        elements.list.iter().map(|element| element.kind.name()).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn a_document_is_split_in_reading_order() {
        let (_folder, project) = open(&[("main.tex", TEXT), ("sub.tex", "読み込んだ段落\n")]);
        let elements = Elements::read(&project);
        assert_eq!(kinds(&elements), "x h p p eq p h fig list x p h p x p x p x bib");
        let find = |id: &str| elements.find(&project, id).map(|at| &elements.list[at]);
        assert_eq!(find("sec:a").unwrap().kind, Kind::Heading);
        assert_eq!(find("fig:a").unwrap().kind, Kind::Figure);
        assert_eq!(find("a").unwrap().kind, Kind::Work);
        assert_eq!(source(&project, &elements.list[3]), "次の段落\\footnote{中\n\n空行}。");
        assert_eq!(elements.list[7].parent, Some(6));
        assert_eq!(elements.list[6].parent, Some(1));
        assert_eq!(title(&project, &elements.list[2], 5), "最初の段落…");
    }

    #[test]
    fn the_same_text_gets_different_names() {
        let (_folder, project) = open(&[("main.tex", TEXT), ("sub.tex", "x\n")]);
        let elements = Elements::read(&project);
        let same: Vec<_> =
            elements.list.iter().filter(|element| source(&project, element) == "同じ").collect();
        // 前が見出しのものは前後で決まり、残りの2つは番号で分ける。
        assert_eq!(same.len(), 3);
        assert!(same[0].unique && !same[1].unique && !same[2].unique);
        assert!(same[1].id.ends_with("~1") && same[2].id.ends_with("~2"));
        let ids: std::collections::BTreeSet<_> = elements.list.iter().map(|e| &e.id).collect();
        assert_eq!(ids.len(), elements.list.len());
    }

    #[test]
    fn a_changed_text_gets_a_new_name() {
        let (_folder, mut project) = open(&[("main.tex", TEXT), ("sub.tex", "x\n")]);
        let before = Elements::read(&project);
        let at = TEXT.find("続き").unwrap();
        let edit = crate::document::Edit::insert(at, "手");
        project.apply(BTreeMap::from([("main.tex".to_owned(), vec![edit])]), "x").unwrap();
        let after = Elements::read(&project);
        assert_ne!(before.list[2].id, after.list[2].id);
        assert_ne!(before.rev, after.rev);
        let same = before.list.iter().zip(&after.list).filter(|(a, b)| a.id == b.id).count();
        assert_eq!(same, before.list.len() - 1);
    }

    #[test]
    fn a_section_stops_before_the_bibliography() {
        let (_folder, project) = open(&[("main.tex", TEXT), ("sub.tex", "x\n")]);
        let parts = split(&project, "main.tex");
        let last = parts.iter().rposition(|element| element.kind == Kind::Heading).unwrap();
        let span = section_span(&project, &parts, last);
        assert!(TEXT[span.clone()].ends_with("\\newpage"));
        assert!(TEXT[span].starts_with("\\section{終わり}"));
        let first = section_span(&project, &parts, 1);
        assert!(TEXT[first].ends_with("\\input{sub}"));
    }
}
