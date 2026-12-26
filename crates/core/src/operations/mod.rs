//! エージェントの操作。1回分をまとめて当て、対象の外を変えないことを確かめる。

mod fields;
mod float;
mod source;
mod text;

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde_json::Value;

use crate::desk::Desk;
use crate::diagnostics::Diagnostic;
use crate::document::Edit;
use crate::elements::{self, Element, Elements, Kind};
use crate::gate::{self, Cleaned, Edits, Fault};
use crate::index::Span;
use crate::insert::{self, Shape};
use crate::project::RelationKind;
use crate::symbols;

pub use fields::Fields;
pub use float::steps_of;
pub use source::fixes;

/// 操作の名前と、`help` に出す項目。
pub const HELP: &[(&str, &str)] = &[
    ("text", text::TEXT),
    ("sub", text::SUB),
    ("head", text::HEAD),
    ("move", text::MOVE),
    ("del", text::DEL),
    ("list", text::LIST),
    ("fig", float::FIG),
    ("table", float::TABLE),
    ("code", float::CODE),
    ("flow", float::FLOW),
    ("math", source::MATH),
    ("url", source::URL),
    ("bib", source::BIB),
    ("cite", source::CITE),
    ("fix", source::FIX),
];

/// 本文が変わっても追い続ける範囲。
#[derive(Clone, Debug)]
struct Track {
    file: String,
    span: Span,
    alive: bool,
}

/// 1つの操作の結果。
#[derive(Default)]
pub(crate) struct Change {
    pub edits: Edits,
    /// 対象のほかに触れてよい範囲。対象そのものと、入れる場所は書かなくてよい。
    pub scope: Vec<(String, Span)>,
    pub packages: BTreeSet<String>,
    pub unknown: BTreeSet<String>,
    pub result: Outcome,
}

#[derive(Default)]
pub(crate) enum Outcome {
    /// 前からある要素を変えた。
    Kept(usize),
    /// 新しく入れた。ファイル、編集の位置、入れた文字の中での要素の範囲。
    Made(String, usize, Span),
    /// 移した。元の範囲と、`Made` と同じ3つ。
    Moved(String, Span, String, usize, Span),
    #[default]
    Gone,
}

impl Change {
    /// 対象の中の変更。
    fn edit(&mut self, file: &str, edit: Edit) {
        self.edits.entry(file.to_owned()).or_default().push(edit);
    }

    /// 対象の外で、一緒に変えるもの。参照や、文書全体の設定など。
    fn edit_outside(&mut self, file: &str, edit: Edit) {
        self.scope.push((file.to_owned(), edit.range.clone()));
        self.edit(file, edit);
    }

    /// 検査を通した文字を使う。要るパッケージも引き継ぐ。
    fn take(&mut self, cleaned: Cleaned) -> String {
        self.packages.extend(cleaned.packages);
        self.unknown.extend(cleaned.unknown);
        cleaned.text
    }
}

/// 入れる場所。
#[derive(Clone, Debug)]
pub(crate) struct Spot {
    pub file: String,
    pub at: usize,
    side: Side,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Side {
    /// 要素の後ろ。
    After,
    /// 見出しのすぐ下。
    Under,
    Before,
}

/// 操作を1回分まとめて当てるときの状態。
pub struct Run<'a> {
    pub desk: &'a mut Desk,
    start: Elements,
    tracks: Vec<Track>,
    ids: HashMap<String, usize>,
    /// `as` の名前。失敗した操作の名前は `None`。
    names: BTreeMap<String, Option<usize>>,
    /// 前の `do` で変わった ID の、いまの ID。
    moved: &'a BTreeMap<String, String>,
    /// 操作ごとの、結果の範囲。
    results: Vec<Option<usize>>,
    /// 足したパッケージ。
    added: BTreeSet<String>,
    unknown: BTreeSet<String>,
}

/// すべて通ったときの結果。
#[derive(Clone, Debug, Default)]
pub struct Done {
    /// 操作ごとの、できた要素の ID。消したときは空。
    pub new: Vec<Vec<String>>,
    pub packages: Vec<String>,
    pub warnings: Vec<Fault>,
    /// 変わった ID。前と後。
    pub moved: Vec<(String, String)>,
    /// 当てた後の、文書全体の版。
    pub rev: String,
}

/// JSON の操作。1つでも、並びでもよい。
pub fn parse(text: &str) -> Result<Vec<Value>, String> {
    let text = text.trim_start_matches('\u{feff}');
    match serde_json::from_str::<Value>(text) {
        Ok(Value::Array(all)) if !all.is_empty() => Ok(all),
        Ok(one @ Value::Object(_)) => Ok(vec![one]),
        Ok(_) => Err("操作の並びか、1つの操作を渡す".into()),
        Err(error) => Err(format!("JSON を読めない（{} 行 {} 字）", error.line(), error.column())),
    }
}

/// 操作を順に当てる。1つでも通らなければ、理由をまとめて返す。`desk` は途中の状態になる。
/// `start` と `before` は、当てる前の要素と問題。
pub fn run(
    desk: &mut Desk,
    ops: &[Value],
    start: Elements,
    before: &[Diagnostic],
    moved: &BTreeMap<String, String>,
) -> Result<Done, Vec<Fault>> {
    let mut run = Run {
        tracks: Vec::with_capacity(start.list.len()),
        ids: HashMap::with_capacity(start.list.len()),
        start,
        desk,
        names: BTreeMap::new(),
        moved,
        results: Vec::new(),
        added: BTreeSet::new(),
        unknown: BTreeSet::new(),
    };
    for (number, element) in run.start.list.iter().enumerate() {
        run.ids.insert(element.id.clone(), number);
        let (file, span) = (element.file.clone(), element.span.clone());
        run.tracks.push(Track { file, span, alive: true });
    }
    let mut faults = Vec::new();
    for (i, op) in ops.iter().enumerate() {
        let name = op.get("as").and_then(Value::as_str).map(str::to_owned);
        let result = run.step(op);
        let track = match result {
            Ok(track) => Some(track),
            Err(fault) => {
                // 失敗した操作の結果に頼るものは、二重に知らせない。
                if fault.code != "skipped" {
                    faults.push(Fault { i: Some(i), ..fault });
                }
                None
            }
        };
        if let Some(name) = name {
            run.names.insert(name, track);
        }
        run.results.push(track);
    }
    if !faults.is_empty() {
        return Err(faults);
    }
    run.finish(before)
}

impl Run<'_> {
    fn step(&mut self, op: &Value) -> Result<usize, Fault> {
        let mut fields = Fields::new(op)?;
        let name = fields.need("op")?;
        if let Some(name) = fields.text("as")? {
            let good = !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_');
            if !good || self.names.contains_key(&name) {
                return Err(Fault::new("field", "as は、重ならない英数字の名前にする").of(name));
            }
        }
        let change = match name.as_str() {
            "text" => self.text(&mut fields)?,
            "sub" => self.sub(&mut fields)?,
            "head" => self.head(&mut fields)?,
            "move" => self.shift(&mut fields)?,
            "del" => self.delete(&mut fields)?,
            "list" => self.list(&mut fields)?,
            "fig" => self.figure(&mut fields)?,
            "table" => self.table(&mut fields)?,
            "code" => self.code(&mut fields)?,
            "flow" => self.flow(&mut fields)?,
            "math" => self.math(&mut fields)?,
            "url" => self.url(&mut fields)?,
            "bib" => self.bib(&mut fields)?,
            "cite" => self.cite(&mut fields)?,
            "fix" => self.fix(&mut fields)?,
            _ => {
                let names: Vec<&str> = HELP.iter().map(|(name, _)| *name).collect();
                return Err(Fault::new("op", names.join(" ")).of(name));
            }
        };
        self.apply(change)
    }

    /// 編集を当てて、要素の範囲を追う。結果の範囲の番号を返す。
    fn apply(&mut self, change: Change) -> Result<usize, Fault> {
        let Change { mut edits, mut scope, packages, unknown, result } = change;
        match &result {
            Outcome::Kept(number) => {
                let track = &self.tracks[*number];
                scope.push((track.file.clone(), track.span.clone()));
            }
            Outcome::Made(file, at, _) => scope.push((file.clone(), *at..*at)),
            Outcome::Moved(from, span, to, at, _) => {
                scope.push((from.clone(), span.clone()));
                scope.push((to.clone(), *at..*at));
            }
            Outcome::Gone => {}
        }
        gate::scope(self.desk, &edits, &scope)?;
        let missing: Vec<String> = packages
            .into_iter()
            .filter(|name| !symbols::is_loaded(&self.desk.facts.packages, name))
            .collect();
        for name in &missing {
            if !self.desk.with_rules(|rules| rules.add_package(&mut edits, name)) {
                return Err(Fault::new("package", format!("{name} を読み込む場所がない")));
            }
        }
        // 移すものは、元の範囲の中の要素を、移した先へ付け替える。
        let carried: Vec<(usize, usize, usize)> = match &result {
            Outcome::Moved(file, span, ..) => self
                .tracks
                .iter()
                .enumerate()
                .filter(|(_, t)| {
                    t.alive
                        && t.file == *file
                        && span.start <= t.span.start
                        && t.span.end <= span.end
                })
                .map(|(number, t)| (number, t.span.start - span.start, t.span.len()))
                .collect(),
            _ => Vec::new(),
        };
        let landed = |file: &str, at: usize, inner: &Span| {
            let moved: isize = edits.get(file).map_or(0, |edits| {
                let before =
                    edits.iter().filter(|edit| edit.range.end <= at && edit.range.start < at);
                before.map(|edit| edit.text.len() as isize - edit.range.len() as isize).sum()
            });
            let start = at.saturating_add_signed(moved);
            start + inner.start..start + inner.end
        };
        let place = match &result {
            Outcome::Made(file, at, inner) | Outcome::Moved(_, _, file, at, inner) => {
                Some((file.clone(), landed(file, *at, inner)))
            }
            _ => None,
        };
        self.desk
            .project
            .apply(edits.clone(), "do")
            .map_err(|_| Fault::new("broken", "後ろの部分の意味が変わる"))?;
        for (file, edits) in &mut edits {
            edits.sort_by_key(|edit| std::cmp::Reverse((edit.range.start, edit.range.end)));
            for edit in edits {
                for track in self.tracks.iter_mut().filter(|track| track.file == *file) {
                    follow(track, &edit.range, edit.text.len());
                }
            }
        }
        if !missing.is_empty() {
            self.desk.refresh();
            self.added.extend(missing);
        }
        self.unknown.extend(unknown);
        if let (Outcome::Moved(..), Some((file, span))) = (&result, &place) {
            for (number, offset, length) in carried {
                let start = span.start + offset;
                self.tracks[number] =
                    Track { file: file.clone(), span: start..start + length, alive: true };
            }
        }
        Ok(match (result, place) {
            (Outcome::Kept(number), _) => {
                self.settle(number);
                number
            }
            (Outcome::Gone, _) => {
                self.tracks.push(Track { file: String::new(), span: 0..0, alive: false });
                self.tracks.len() - 1
            }
            (_, Some((file, span))) => {
                self.tracks.push(Track { file, span, alive: true });
                self.tracks.len() - 1
            }
            (_, None) => return Err(Fault::new("broken", "入れた場所がわからない")),
        })
    }

    /// 変えた要素の範囲を、いまの要素に合わせ直す。
    fn settle(&mut self, number: usize) {
        let track = self.tracks[number].clone();
        if let Some(element) = self.element_at(&track) {
            self.tracks[number].span = element.span;
        }
    }

    fn element_at(&self, track: &Track) -> Option<Element> {
        elements::split(&self.desk.project, &track.file)
            .into_iter()
            .find(|e| e.span.start < track.span.end && track.span.start < e.span.end)
    }

    // ---- 対象と場所 ----

    /// 名前か ID の指す要素の番号。
    fn track(&self, id: &str) -> Result<usize, Fault> {
        if let Some(name) = id.strip_prefix('@') {
            return match self.names.get(name) {
                Some(Some(number)) => Ok(*number),
                Some(None) => Err(Fault::new("skipped", "")),
                None => Err(Fault::new("name", "この名前の操作が、前にない").of(id)),
            };
        }
        if let Some(number) = self.ids.get(id) {
            return Ok(*number);
        }
        if let Some(number) = self.start.find(&self.desk.project, id) {
            return Ok(number);
        }
        // この呼び出しの中で付けたラベル。
        let made = (0..self.tracks.len()).rev().find(|number| {
            let track = &self.tracks[*number];
            track.alive
                && *number >= self.start.list.len()
                && self.element_at(track).is_some_and(|e| e.label.as_deref() == Some(id))
        });
        if let Some(number) = made {
            return Ok(number);
        }
        let mut now = id;
        // 何度か変わったものも、いまの ID までたどる。
        for _ in 0..self.moved.len() {
            match self.moved.get(now) {
                Some(next) => now = next,
                None => break,
            }
        }
        let known = self.ids.get(now).map(|number| &self.start.list[*number]);
        Err(match known {
            Some(element) => {
                let title = elements::title(&self.desk.project, element, 16);
                Fault::new("stale", format!("いまは {} {title}", element.id)).of(id)
            }
            None => Fault::new("stale", "この ID はもうない。map で確かめる").of(id),
        })
    }

    /// 対象の要素と、その番号。`rev` と `if` もここで確かめる。
    fn target(&self, fields: &mut Fields) -> Result<(usize, Element), Fault> {
        let id = fields.need("id")?;
        self.resolve(&id, fields)
    }

    fn resolve(&self, id: &str, fields: &mut Fields) -> Result<(usize, Element), Fault> {
        let number = self.track(id)?;
        let rev = fields.text("rev")?;
        if let Some(rev) = &rev
            && *rev != self.start.rev
        {
            let hint = format!("いまの rev は {}。map で確かめる", self.start.rev);
            return Err(Fault::new("stale", hint).of(id));
        }
        if rev.is_none() && self.start.list.get(number).is_some_and(|element| !element.unique) {
            return Err(Fault::new("ambiguous", "同じ中身がほかにもある。rev を付ける").of(id));
        }
        let track = &self.tracks[number];
        let gone = || Fault::new("gone", "前の操作で消えた").of(id);
        if !track.alive {
            return Err(gone());
        }
        let element = self.element_at(track).ok_or_else(gone)?;
        if let Some(hash) = fields.text("if")? {
            let now = elements::short(&[elements::source(&self.desk.project, &element)], 5);
            if hash != now {
                return Err(Fault::new("stale", format!("いまの中身は {now}")).of(id));
            }
        }
        Ok((number, element))
    }

    /// 入れる場所。`whole` なら、見出しの後ろは節全体の後ろを指す。
    fn spot(&self, fields: &mut Fields, whole: bool) -> Result<Spot, Fault> {
        let at = fields.need("at")?;
        if at == "start" || at == "end" {
            return self.edge(at == "end");
        }
        let Some((side, id)) = at.split_once(':') else {
            let hint = "at は after:ID・before:ID・in:見出しのID・start・end";
            return Err(Fault::new("field", hint).of(at));
        };
        let (number, mut element) = self.resolve(id, fields)?;
        let file = element.file.clone();
        // この呼び出しで入れたものは、いくつかの段落をまとめて指す。
        if number >= self.start.list.len() && element.kind != Kind::Heading {
            element.span = self.tracks[number].span.clone();
        }
        let heading = element.kind == Kind::Heading;
        if element.kind == Kind::Work {
            return Err(Fault::new("kind", "参考文献の中には入れられない").of(id));
        }
        let end = || {
            let parts = elements::split(&self.desk.project, &file);
            let number = parts.iter().position(|part| part.span.start == element.span.start)?;
            Some(elements::section_span(&self.desk.project, &parts, number).end)
        };
        let (at, side) = match side {
            "before" => (element.span.start, Side::Before),
            "after" if heading && whole => (end().unwrap_or(element.span.end), Side::After),
            "after" if heading => (element.span.end, Side::Under),
            "after" => (element.span.end, Side::After),
            "in" if heading => match end() {
                Some(end) if end > element.span.end => (end, Side::After),
                _ => (element.span.end, Side::Under),
            },
            "in" => return Err(Fault::new("kind", "in は見出しの ID で指す").of(id)),
            _ => return Err(Fault::new("field", "at は after・before・in").of(at)),
        };
        Ok(Spot { file, at, side })
    }

    /// 本文の最初か最後。
    fn edge(&self, end: bool) -> Result<Spot, Fault> {
        let project = &self.desk.project;
        let root = project.root().ok_or_else(|| Fault::new("root", "最初に読むファイルがない"))?;
        let parts = elements::split(project, root);
        let own = parts.iter().filter(|element| {
            element.kind != Kind::Work && {
                let text = elements::source(project, element);
                !text.starts_with("\\bibliography") && !text.starts_with("\\printbibliography")
            }
        });
        // 分けたファイルを読み込む所も、本文の一部。
        let inputs = project.relations_of(root).into_iter();
        let inputs = inputs.filter(|relation| relation.kind == RelationKind::Tex);
        let spans = own.map(|element| element.span.clone()).chain(inputs.map(|input| input.span));
        let file = root.to_owned();
        let at = if end {
            spans.map(|span| span.end).max().map(|at| (at, Side::After))
        } else {
            spans.map(|span| span.start).min().map(|at| (at, Side::Before))
        };
        if let Some((at, side)) = at {
            return Ok(Spot { file, at, side });
        }
        let (document, index) = project
            .document(root)
            .zip(project.index(root))
            .ok_or_else(|| Fault::new("root", "最初に読むファイルがない"))?;
        let body = index.body(document.text().len());
        Ok(Spot { file, at: body.start, side: Side::Under })
    }

    /// `body` を、自分の行と空行を持つ形で入れる。
    fn place(&self, change: &mut Change, spot: &Spot, body: &str) -> Result<(), Fault> {
        self.place_with(change, spot, body, false)
    }

    /// 前の文に続ける。別の行の数式の前に空行があると、余計にあく。
    fn place_tight(&self, change: &mut Change, spot: &Spot, body: &str) -> Result<(), Fault> {
        self.place_with(change, spot, body, true)
    }

    fn place_with(
        &self,
        change: &mut Change,
        spot: &Spot,
        body: &str,
        tight: bool,
    ) -> Result<(), Fault> {
        let project = &self.desk.project;
        let gone = || Fault::new("gone", "入れる場所がない");
        let (document, index) =
            project.document(&spot.file).zip(project.index(&spot.file)).ok_or_else(gone)?;
        let (text, newline) = (document.text(), document.newline());
        let body = body.trim_matches('\n').replace('\n', newline);
        let line = document.line_range(document.line_of(spot.at));
        let double = if tight { newline.to_owned() } else { newline.repeat(2) };
        let (at, before, after) = match spot.side {
            Side::After | Side::Under => {
                let rest = text[spot.at..line.end].trim();
                let own = rest.is_empty() || rest.starts_with('%');
                let at = if own { line.end } else { spot.at };
                let lead = if spot.side == Side::Under { newline } else { double.as_str() };
                let next = &text[at..];
                let next = next.strip_prefix(newline).unwrap_or(next);
                let first = next.lines().next().unwrap_or("").trim();
                let after = if !own {
                    double.as_str()
                } else if first.is_empty() || first.starts_with("\\end{") {
                    ""
                } else {
                    newline
                };
                // 行の終わりに注釈があれば、その次の行に入れる。注釈の後ろでは、一緒に消えてしまう。
                match text[at..].strip_prefix(newline) {
                    Some(_) if own && !rest.is_empty() => {
                        let lead = lead.strip_prefix(newline).unwrap_or(lead);
                        (at + newline.len(), lead.to_owned(), format!("{after}{newline}"))
                    }
                    _ => (at, lead.to_owned(), after.to_owned()),
                }
            }
            Side::Before => {
                let own = text[line.start..spot.at].trim().is_empty();
                let at = if own { line.start } else { spot.at };
                let above = text[..at].strip_suffix(newline).unwrap_or(&text[..at]);
                let above = above.rsplit('\n').next().unwrap_or("").trim();
                let plain = above.is_empty()
                    || above.starts_with("\\begin{")
                    || above.starts_with("\\section")
                    || above.starts_with('%');
                let lead = match (own, plain) {
                    (false, _) => double.as_str(),
                    (true, true) => "",
                    (true, false) => newline,
                };
                (at, lead.to_owned(), double.clone())
            }
        };
        insert::check(document, &index, at, Shape::Block)
            .map_err(|_| Fault::new("place", "ここには入れられない"))?;
        let inner = before.len()..before.len() + body.len();
        change.edit(&spot.file, Edit::insert(at, format!("{before}{body}{after}")));
        if let Outcome::Moved(from, span, ..) = &change.result {
            change.result =
                Outcome::Moved(from.clone(), span.clone(), spot.file.clone(), at, inner);
        } else {
            change.result = Outcome::Made(spot.file.clone(), at, inner);
        }
        Ok(())
    }

    /// 本文の中の `{@名前}` を、その操作が付けたラベルにする。
    fn fill_names(&self, text: &str) -> Result<String, Fault> {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(at) = rest.find("{@") {
            let end = rest[at..].find('}').map(|end| at + end);
            let Some(end) = end else { break };
            let name = &rest[at + 2..end];
            let number = self.track(&format!("@{name}"))?;
            let element = self.element_at(&self.tracks[number]);
            let label = element.and_then(|element| element.label);
            let label = label.ok_or_else(|| Fault::new("label", "ラベルのない要素").of(name))?;
            out.push_str(&rest[..at + 1]);
            out.push_str(&label);
            rest = &rest[end..];
        }
        out.push_str(rest);
        Ok(out)
    }

    fn prose(&self, change: &mut Change, text: &str, line: bool) -> Result<String, Fault> {
        let text = self.fill_names(text)?;
        Ok(change.take(gate::prose(self.desk, &text, line)?))
    }

    // ---- 仕上げ ----

    fn finish(self, before: &[Diagnostic]) -> Result<Done, Vec<Fault>> {
        let desk = &*self.desk;
        let mut faults = Vec::new();
        for path in desk.project.modified() {
            if let Some(Err(c)) = desk.project.document(&path).map(|document| document.to_bytes()) {
                let hint = format!("「{c}」は、このファイルの文字コードで書けない");
                faults.push(Fault::new("encoding", hint).of(path));
            }
        }
        let (now, after) = desk.survey();
        let id_at = |file: &str, at: usize| {
            let inside = |e: &&Element| {
                e.file == file && e.span.start <= at && at < e.span.end.max(e.span.start + 1)
            };
            now.list.iter().find(inside).map(|element| element.id.clone())
        };
        let mut warnings = Vec::new();
        for found in gate::added(before, &after) {
            let place = found.file.as_deref().zip(found.span.as_ref());
            // 問題のある所を変えた操作。わからなければ、付けない。
            let i = place.and_then(|(file, span)| {
                self.results.iter().rposition(|track| {
                    track.is_some_and(|number| {
                        let track = &self.tracks[number];
                        track.alive
                            && track.file == file
                            && track.span.start <= span.end
                            && span.start <= track.span.end
                    })
                })
            });
            let fault = Fault {
                i,
                code: found.rule.clone(),
                id: place.and_then(|(file, span)| id_at(file, span.start)),
                hint: found.message.clone(),
            };
            if gate::stops(found) { faults.push(fault) } else { warnings.push(fault) }
        }
        if !faults.is_empty() {
            return Err(faults);
        }
        for name in &self.unknown {
            warnings.push(
                Fault::new("unknown", "この命令の定義が見つからない").of(format!("\\{name}")),
            );
        }
        let new = self
            .results
            .iter()
            .map(|track| {
                let Some(track) = track.map(|number| &self.tracks[number]).filter(|t| t.alive)
                else {
                    return Vec::new();
                };
                now.list
                    .iter()
                    .filter(|e| {
                        e.file == track.file
                            && e.span.start < track.span.end
                            && track.span.start < e.span.end
                    })
                    .map(|element| element.id.clone())
                    .collect()
            })
            .collect();
        let known: BTreeSet<&String> = now.list.iter().map(|element| &element.id).collect();
        let places: HashMap<(&str, usize), &String> =
            now.list.iter().map(|e| ((e.file.as_str(), e.span.start), &e.id)).collect();
        let moved = self
            .start
            .list
            .iter()
            .zip(&self.tracks)
            .filter(|(element, track)| track.alive && !known.contains(&element.id))
            .filter_map(|(element, track)| {
                let id = places.get(&(track.file.as_str(), track.span.start))?;
                Some((element.id.clone(), (*id).clone()))
            })
            .collect();
        let packages = self.added.into_iter().collect();
        Ok(Done { new, packages, warnings, moved, rev: now.rev })
    }
}

/// 編集に合わせて、追っている範囲を動かす。後ろの編集から順に渡すこと。
fn follow(track: &mut Track, edit: &Span, new: usize) {
    let span = track.span.clone();
    let shift = |at: usize| at + new - edit.len();
    if edit.end <= span.start {
        track.span = shift(span.start)..shift(span.end);
    } else if edit.start >= span.end {
        // 後ろの変更は関係しない。
    } else if span.start <= edit.start && edit.end <= span.end {
        track.alive &= new > 0 || *edit != span;
        track.span.end = shift(span.end);
    } else {
        track.alive = false;
    }
}
