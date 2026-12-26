//! 段落・見出し・箇条書きと、移す・消す。

use serde_json::Value;

use crate::document::Edit;
use crate::elements::{self, Element, Kind};
use crate::gate::{self, Fault};
use crate::index::{Index, Span, is_code};
use crate::outline;

use super::{Change, Fields, Outcome, Run};

pub(super) const TEXT: &str = "段落を入れる・置き換える\n\
    {\"op\":\"text\",\"at\":\"in:sec:a\",\"text\":\"…\"}  {\"op\":\"text\",\"id\":\"p4f1c\",\"text\":\"…\"}\n\
    text: 空行で段落を分ける。$…$・\\ref・\\cite・\\textbf など文中の TeX を書ける。% & # _ は自動で逃がす";
pub(super) const SUB: &str = "要素の中の文字だけを置き換える\n\
    {\"op\":\"sub\",\"id\":\"p4f1c\",\"from\":\"旧\",\"to\":\"新\"}\n\
    from: その要素に1か所だけある、ソースのままの文字";
pub(super) const HEAD: &str = "見出しを足す・変える\n\
    {\"op\":\"head\",\"at\":\"after:sec:a\",\"title\":\"…\",\"level\":1,\"label\":\"sec:b\"}\n\
    {\"op\":\"head\",\"id\":\"sec:b\",\"title\":\"…\",\"level\":2,\"label\":\"sec:c\"}\n\
    level: 0 chapter・1 section・2 subsection・3 subsubsection。after:見出し は節全体の後ろ。\
    level を変えると下の見出しも動き、label を変えると参照も直る";
pub(super) const MOVE: &str = "移す。見出しは中身ごと\n\
    {\"op\":\"move\",\"id\":\"fig:a\",\"at\":\"after:p4f1c\"}";
pub(super) const DEL: &str = "消す。見出しは中身ごと。ほかから参照されていれば止まる\n\
    {\"op\":\"del\",\"id\":\"p4f1c\"}";
pub(super) const LIST: &str = "箇条書きを入れる・置き換える\n\
    {\"op\":\"list\",\"at\":\"after:p4f1c\",\"items\":[\"…\",[\"内側\",\"…\"],\"…\"],\"ordered\":true}\n\
    items: 文字か、内側の並び。ordered: 番号付き";

/// 節の階層。`level` の 1 が `\section`。
const TOP: i32 = 1;

/// 索引の中の、要素に当たる見出しの番号。
fn heading_of(index: &Index, element: &Element) -> Option<usize> {
    index.headings.iter().position(|heading| heading.span.start == element.span.start)
}

impl Run<'_> {
    pub(super) fn text(&mut self, fields: &mut Fields) -> Result<Change, Fault> {
        let text = fields.need("text")?;
        let mut change = Change::default();
        if fields.has("at") {
            let spot = self.spot(fields, false)?;
            fields.finish()?;
            let text = self.prose(&mut change, &text, false)?;
            if text.is_empty() {
                return Err(Fault::new("field", "text が空"));
            }
            self.place(&mut change, &spot, &text)?;
            return Ok(change);
        }
        let (number, element) = self.target(fields)?;
        fields.finish()?;
        if element.kind != Kind::Paragraph {
            let hint = format!("段落ではない（{}）。sub か専用の操作を使う", element.kind.name());
            return Err(Fault::new("kind", hint));
        }
        let source = elements::source(&self.desk.project, &element);
        if self.has_comment(&element) {
            return Err(Fault::new("comment", "段落の中に注釈がある。sub で変える"));
        }
        let text = self.prose(&mut change, &text, false)?;
        if text.is_empty() {
            return Err(Fault::new("field", "text が空。消すには del を使う"));
        }
        let text = self.with_newline(&element.file, &text);
        if text != source {
            change.edit(&element.file, Edit::new(element.span.clone(), text));
        }
        change.result = Outcome::Kept(number);
        Ok(change)
    }

    pub(super) fn with_newline(&self, file: &str, text: &str) -> String {
        let newline = self.desk.project.document(file).map_or("\n", |document| document.newline());
        text.replace('\n', newline)
    }

    fn has_comment(&self, element: &Element) -> bool {
        let Some(index) = self.desk.project.index(&element.file) else { return false };
        index.tokens.iter().any(|token| {
            token.kind == crate::lexer::Kind::Comment
                && element.span.start <= token.start
                && token.end <= element.span.end
        })
    }

    pub(super) fn sub(&mut self, fields: &mut Fields) -> Result<Change, Fault> {
        let (from, to) = (fields.need("from")?, fields.need("to")?);
        let (number, element) = self.target(fields)?;
        fields.finish()?;
        let source = elements::source(&self.desk.project, &element).to_owned();
        let from = self.with_newline(&element.file, &from.replace("\r\n", "\n"));
        let count = if from.is_empty() { 0 } else { source.matches(&from).count() };
        if count != 1 {
            let hint = format!("from が {count} か所にある。1か所に決まる文字にする");
            return Err(Fault::new("from", hint));
        }
        let start = element.span.start + source.find(&from).unwrap_or(0);
        let span = start..start + from.len();
        let mut change = Change::default();
        let to = self.replacement(&mut change, &element, &span, &from, &to)?;
        let to = self.with_newline(&element.file, &to);
        if to != from {
            change.edit(&element.file, Edit::new(span, to));
        }
        change.result = Outcome::Kept(number);
        Ok(change)
    }

    /// 置き換える場所に合わせて、入れる文字を確かめる。
    fn replacement(
        &self,
        change: &mut Change,
        element: &Element,
        span: &Span,
        from: &str,
        to: &str,
    ) -> Result<String, Fault> {
        let project = &self.desk.project;
        let gone = || Fault::new("gone", "要素がない");
        let index = project.index(&element.file).ok_or_else(gone)?;
        let inside = |outer: &Span| outer.start <= span.start && span.end <= outer.end;
        if let Some(code) = index.environments.iter().find(|e| is_code(&e.name) && inside(&e.body))
        {
            return gate::raw(to, &code.name);
        }
        if index.math.iter().any(|math| inside(&math.body)) {
            if to.trim().is_empty() {
                return Ok(to.to_owned());
            }
            let lead = &to[..to.len() - to.trim_start().len()];
            let tail = &to[to.trim_end().len()..];
            let text = change.take(gate::formula(self.desk, to)?);
            return Ok(format!("{lead}{text}{tail}"));
        }
        // 名前の一部を変えると、行き先が変わる。参照は `\ref{…}` ごと変えてもらう。
        let names = index.labels.iter().chain(&index.bib_items).map(|label| &label.span);
        let calls = index.images.iter().chain(&index.inputs).chain(&index.settings);
        let mut fixed = names.chain(calls.map(|call| &call.span));
        if fixed.any(|fixed| span.start < fixed.end && fixed.start < span.end) {
            return Err(Fault::new("use", "ラベル・画像・設定は、専用の操作で変える"));
        }
        let edges = index.environments.iter().flat_map(|environment| {
            let (outer, body) = (&environment.span, &environment.body);
            [outer.start..body.start, body.end..outer.end]
        });
        if edges.into_iter().any(|edge| span.start < edge.end && edge.start < span.end) {
            return Err(Fault::new("use", "環境の始まりと終わりは変えられない"));
        }
        // `\item` を含めて変えるときは、箇条書きの数を変えない。
        let items = |text: &str| text.matches("\\item").count();
        if element.kind == Kind::List && items(from) != items(to) {
            return Err(Fault::new("use", "項目の数を変えるには list を使う"));
        }
        if items(from) > 0 && from.starts_with("\\item") && to.starts_with("\\item") {
            let rest = to["\\item".len()..].trim_start();
            return Ok(format!("\\item {}", self.prose(change, rest, false)?));
        }
        let lead = &to[..to.len() - to.trim_start().len()];
        let tail = &to[to.trim_end().len()..];
        if to.trim().is_empty() {
            return Ok(to.to_owned());
        }
        let line = element.kind != Kind::Paragraph;
        let text = self.prose(change, to, line)?;
        if element.kind == Kind::Table && has_bare_ampersand(&text) {
            return Err(Fault::new("use", "セルの区切りは table で変える"));
        }
        Ok(format!("{lead}{text}{tail}"))
    }

    // ---- 見出し ----

    fn level(&self, fields: &mut Fields) -> Result<Option<u8>, Fault> {
        let Some(written) = fields.text("level")? else { return Ok(None) };
        let headings = &self.desk.project.syntax().headings;
        let found = match written.parse::<i32>() {
            Ok(number) => u8::try_from(number + TOP).ok(),
            Err(_) => headings.get(written.as_str()).copied(),
        };
        let found = found.filter(|level| headings.values().any(|known| known == level));
        let hint = "level は 0 chapter・1 section・2 subsection・3 subsubsection";
        found.map(Some).ok_or_else(|| Fault::new("field", hint))
    }

    fn command_for(&self, level: u8) -> Result<String, Fault> {
        let project = &self.desk.project;
        // 文書のどこかで使っているものを優先する。
        let used = project.reachable().into_iter().find_map(|path| {
            let index = project.index(&path)?;
            let known = index.headings.iter().find(|heading| heading.level == level)?;
            Some(known.command.clone())
        });
        let index = Index::default();
        used.or_else(|| outline::command_for(&index, project.syntax(), level))
            .ok_or_else(|| Fault::new("field", "この階層の見出しがない"))
    }

    pub(super) fn head(&mut self, fields: &mut Fields) -> Result<Change, Fault> {
        let level = self.level(fields)?;
        let label = fields.text("label")?;
        let mut change = Change::default();
        if fields.has("at") {
            let title = fields.need("title")?;
            let spot = self.spot(fields, true)?;
            fields.finish()?;
            let title = self.prose(&mut change, &title, true)?;
            if title.is_empty() {
                return Err(Fault::new("field", "title が空"));
            }
            let command = self.command_for(level.unwrap_or(1 + TOP as u8))?;
            let label = match label {
                Some(label) => format!("\\label{{{}}}", gate::label(self.desk, &label)?),
                None => String::new(),
            };
            self.place(&mut change, &spot, &format!("\\{command}{{{title}}}{label}"))?;
            return Ok(change);
        }
        let title = fields.text("title")?;
        let (number, element) = self.target(fields)?;
        fields.finish()?;
        let kind = || Fault::new("kind", "見出しではない");
        let project = &self.desk.project;
        let index = project.index(&element.file).ok_or_else(kind)?;
        let heading = heading_of(&index, &element).ok_or_else(kind)?;
        change.result = Outcome::Kept(number);
        if let Some(title) = title {
            let title = self.prose(&mut change, &title, true)?;
            if title.is_empty() {
                return Err(Fault::new("field", "title が空"));
            }
            change.edit(&element.file, Edit::new(index.headings[heading].title.clone(), title));
        }
        if let Some(level) = level {
            let first = index.headings[heading].level;
            let below = index.headings[heading + 1..].iter().take_while(|next| next.level > first);
            for heading in std::iter::once(&index.headings[heading]).chain(below) {
                let new = i32::from(heading.level) + i32::from(level) - i32::from(first);
                let new = u8::try_from(new).map_err(|_| Fault::new("field", "階層を動かせない"))?;
                if new == heading.level {
                    continue;
                }
                let start = heading.span.start + 1;
                let command = self.command_for(new)?;
                let edit = Edit::new(start..start + heading.command.len(), command);
                change.edit(&element.file, edit);
            }
        }
        if let Some(label) = label {
            self.relabel(&mut change, &element, &label, index.headings[heading].span.end)?;
        }
        Ok(change)
    }

    /// ラベルを付けるか、変える。変えるときは、参照も一緒に直す。
    pub(super) fn relabel(
        &self,
        change: &mut Change,
        element: &Element,
        label: &str,
        at: usize,
    ) -> Result<(), Fault> {
        if element.label.as_deref() == Some(label) {
            return Ok(());
        }
        let label = gate::label(self.desk, label)?;
        let Some(old) = &element.label else {
            change.edit(&element.file, Edit::insert(at, format!("\\label{{{label}}}")));
            return Ok(());
        };
        let project = &self.desk.project;
        for path in project.reachable() {
            let Some(index) = project.index(&path) else { continue };
            for named in index.labels.iter().chain(&index.references) {
                if named.name == *old {
                    change.edit(&path, Edit::new(named.name_span.clone(), label.clone()));
                }
            }
        }
        Ok(())
    }

    // ---- 移す・消す ----

    /// 要素の全体。見出しは中身ごと。
    fn whole(&self, element: &Element) -> Span {
        if element.kind != Kind::Heading {
            return element.span.clone();
        }
        let parts = elements::split(&self.desk.project, &element.file);
        let number = parts.iter().position(|part| part.span.start == element.span.start);
        number.map_or(element.span.clone(), |number| {
            elements::section_span(&self.desk.project, &parts, number)
        })
    }

    /// 消す範囲。自分の行と、後ろの空行も含める。
    fn removal(&self, file: &str, span: &Span) -> Span {
        let Some(document) = self.desk.project.document(file) else { return span.clone() };
        let text = document.text();
        let start = text[..span.start].rfind('\n').map_or(0, |at| at + 1);
        let end = text[span.end..].find('\n').map_or(text.len(), |at| span.end + at + 1);
        let alone =
            text[start..span.start].trim().is_empty() && text[span.end..end].trim().is_empty();
        if !alone {
            return span.clone();
        }
        // 前にも空行があるか、見出しのすぐ下なら、後ろの空行を1つにまとめる。
        let above = text[..start].trim_end_matches([' ', '\t', '\r', '\n']);
        let headed = self.desk.project.index(file).is_some_and(|index| {
            let line = text[..above.len()].rfind('\n').map_or(0, |at| at + 1);
            index.headings.iter().any(|h| line <= h.span.start && h.span.start < above.len())
        });
        let blank = headed || text[above.len()..start].matches('\n').count() > 1;
        let mut end = end;
        if blank {
            loop {
                let line = text[end..].find('\n').map_or(text.len(), |at| end + at + 1);
                if line == end || !text[end..line].trim().is_empty() {
                    break;
                }
                end = line;
            }
        }
        start..end
    }

    pub(super) fn shift(&mut self, fields: &mut Fields) -> Result<Change, Fault> {
        let (number, element) = self.target(fields)?;
        let heading = element.kind == Kind::Heading;
        let at = fields.need("at")?;
        if at.split_once(':').is_some_and(|(_, id)| self.track(id) == Ok(number)) {
            return Err(Fault::new("place", "自分の中や隣へは移せない").of(at));
        }
        // `rev` は、移すものと行き先の両方に使う。
        let spot = self.spot(fields, heading)?;
        fields.finish()?;
        if element.kind == Kind::Work {
            return Err(Fault::new("kind", "参考文献は移せない"));
        }
        let span = self.whole(&element);
        if spot.file == element.file && span.start < spot.at && spot.at < span.end {
            return Err(Fault::new("place", "自分の中へは移せない"));
        }
        let text = self
            .desk
            .project
            .document(&element.file)
            .map_or("", |document| &document.text()[span.clone()]);
        let text = text.replace("\r\n", "\n");
        let mut change = Change {
            result: Outcome::Moved(element.file.clone(), span.clone(), String::new(), 0, 0..0),
            ..Change::default()
        };
        self.place(&mut change, &spot, &text)?;
        let gone = self.removal(&element.file, &span);
        // すぐ隣へ移すと、消す空行と入れる場所が重なる。
        let inserted = change.edits.get(&element.file).and_then(|edits| edits.first());
        let touching = inserted
            .is_some_and(|edit| gone.start < edit.range.start && edit.range.start < gone.end);
        change.edit(&element.file, Edit::new(if touching { span } else { gone }, ""));
        Ok(change)
    }

    pub(super) fn delete(&mut self, fields: &mut Fields) -> Result<Change, Fault> {
        let (_, element) = self.target(fields)?;
        fields.finish()?;
        let span = self.whole(&element);
        let users = self.users(&element, &span);
        if !users.is_empty() {
            let hint = format!("参照されている：{}", users.join(" "));
            return Err(Fault::new("referred", hint));
        }
        let mut change = Change::default();
        let gone = self.removal(&element.file, &span);
        change.edit(&element.file, Edit::new(gone, ""));
        Ok(change)
    }

    /// 範囲の中のラベルや文献を、外から参照している要素の ID。
    fn users(&self, element: &Element, span: &Span) -> Vec<String> {
        let project = &self.desk.project;
        let Some(own) = project.index(&element.file) else { return Vec::new() };
        let inside = |at: usize| span.start <= at && at < span.end;
        let names: Vec<&String> = own
            .labels
            .iter()
            .chain(&own.bib_items)
            .filter(|label| inside(label.span.start))
            .map(|label| &label.name)
            .chain(element.label.iter().filter(|_| element.kind == Kind::Code))
            .collect();
        if names.is_empty() {
            return Vec::new();
        }
        let mut found = Vec::new();
        for path in project.reachable() {
            let Some(index) = project.index(&path) else { continue };
            let list =
                if element.kind == Kind::Work { &index.citations } else { &index.references };
            for named in list.iter().filter(|named| names.contains(&&named.name)) {
                if path == element.file && inside(named.span.start) {
                    continue;
                }
                let track = self.tracks.iter().position(|track| {
                    track.alive
                        && track.file == path
                        && track.span.start <= named.span.start
                        && named.span.end <= track.span.end
                });
                let id = track.and_then(|number| self.start.list.get(number));
                let id = id.map_or_else(|| path.clone(), |element| element.id.clone());
                if !found.contains(&id) {
                    found.push(id);
                }
            }
        }
        found
    }

    // ---- 箇条書き ----

    pub(super) fn list(&mut self, fields: &mut Fields) -> Result<Change, Fault> {
        let items = fields.array("items")?.ok_or_else(|| Fault::new("field", "items がない"))?;
        let ordered = fields.flag("ordered")?;
        let mut change = Change::default();
        if fields.has("at") {
            let spot = self.spot(fields, false)?;
            fields.finish()?;
            let name = if ordered == Some(true) { "enumerate" } else { "itemize" };
            let body = self.items(&mut change, items, name, 0)?;
            self.place(&mut change, &spot, &body)?;
            return Ok(change);
        }
        let (number, element) = self.target(fields)?;
        fields.finish()?;
        let index = self.desk.project.index(&element.file);
        let environment = index
            .as_ref()
            .zip(element.environment)
            .filter(|_| element.kind == Kind::List)
            .map(|(index, number)| &index.environments[number]);
        let environment = environment.ok_or_else(|| Fault::new("kind", "箇条書きではない"))?;
        if self.has_comment(&element) {
            return Err(Fault::new("comment", "中に注釈がある。sub で変える"));
        }
        let name = match ordered {
            Some(true) => "enumerate",
            Some(false) => "itemize",
            None => environment.name.as_str(),
        };
        let mut body = self.items(&mut change, items, name, 0)?;
        // 間隔などの指定は残す。
        let source = &elements::source(&self.desk.project, &element);
        let head = &source[..environment.body.start - environment.span.start];
        if name == environment.name && head.contains('[') {
            body = body.replacen(&format!("\\begin{{{name}}}"), head, 1);
        }
        let body = self.with_newline(&element.file, &body);
        change.edit(&element.file, Edit::new(element.span.clone(), body));
        change.result = Outcome::Kept(number);
        Ok(change)
    }

    fn items(
        &self,
        change: &mut Change,
        items: &[Value],
        name: &str,
        depth: usize,
    ) -> Result<String, Fault> {
        if items.is_empty() || depth > 2 {
            return Err(Fault::new("field", "items が空か、入れ子が3段を超える"));
        }
        let indent = "  ".repeat(depth);
        let mut out = format!("\\begin{{{name}}}");
        for (number, item) in items.iter().enumerate() {
            match item {
                Value::String(text) => {
                    let text = self.prose(change, text, false)?;
                    if text.is_empty() {
                        return Err(Fault::new("field", "空の項目がある"));
                    }
                    // `[` で始まる項目は、見出しの指定と取り違えられる。
                    let text = if text.starts_with('[') { format!("{{}}{text}") } else { text };
                    out += &format!("\n{indent}  \\item {text}");
                }
                Value::Array(inner) if number > 0 => {
                    let inner = self.items(change, inner, name, depth + 1)?;
                    out += &format!("\n{indent}  {inner}");
                }
                _ => return Err(Fault::new("field", "items は、文字か内側の並び")),
            }
        }
        out += &format!("\n{indent}\\end{{{name}}}");
        Ok(out)
    }
}

fn has_bare_ampersand(text: &str) -> bool {
    text.replace("\\&", "").contains('&')
}
