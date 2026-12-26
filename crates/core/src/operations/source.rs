//! URL・参考文献・引用・数式と、見つかった問題の直し方。

use std::collections::BTreeMap;

use crate::bibliography;
use crate::desk::Desk;
use crate::diagnostics::Diagnostic;
use crate::document::{Document, Edit};
use crate::elements::{self, Element, Kind};
use crate::fixes::Fix;
use crate::formula::{Formula, Shape};
use crate::gate::{self, Fault};
use crate::index::{Index, MathKind};
use crate::insert::{self, Shape as Place};
use crate::place;
use crate::project::RelationKind;
use crate::url::{self, Mode};

use super::{Change, Fields, Outcome, Run};

pub(super) const URL: &str = "段落に URL を入れる\n\
    {\"op\":\"url\",\"id\":\"p4f1c\",\"url\":\"https://…\",\"text\":\"見せる文字\",\"after\":\"この文字の後\"}\n\
    text を省くと URL をそのまま出す。after を省くと、段落の終わりの句点の前";
pub(super) const BIB: &str = "参考文献を足す・変える。消すのは del\n\
    {\"op\":\"bib\",\"key\":\"smith\",\"text\":\"…\"}  {\"op\":\"bib\",\"id\":\"smith\",\"text\":\"…\",\"key\":\"smith20\"}\n\
    text の代わりに kind と項目を渡すと、文書の書き方にそろえる：\n\
    book: author title publisher year、article: author title journal volume pages year、web: author title url visited";
pub(super) const CITE: &str = "段落に引用を入れる\n\
    {\"op\":\"cite\",\"id\":\"p4f1c\",\"keys\":[\"smith\"],\"after\":\"この文字の後\"}\n\
    after を省くと、段落の終わりの句点の前";
pub(super) const MATH: &str = "別の行の数式を入れる・変える（文中の数式は text の $…$）\n\
    {\"op\":\"math\",\"at\":\"after:p4f1c\",\"tex\":\"E = mc^2\",\"label\":\"eq:e\"}\n\
    {\"op\":\"math\",\"id\":\"eq:e\",\"tex\":\"…\",\"shape\":\"aligned\",\"label\":\"eq:f\"}\n\
    shape: numbered（label があるとき） display（番号なし） aligned（& と \\\\ で複数行）";
pub(super) const FIX: &str = "check が返した直し方を使う\n\
    {\"op\":\"fix\",\"id\":\"k3f9ab\"}";

/// 段落の終わりで、句点の前。
fn before_stop(text: &str) -> usize {
    let end = text.trim_end();
    end.strip_suffix(['。', '．', '.', '）', ')']).map_or(end.len(), |rest| {
        // 「）」の前には入れない。
        if end.ends_with(['）', ')']) { end.len() } else { rest.len() }
    })
}

impl Run<'_> {
    /// 要素の中の、文中に入れる場所。
    fn inline(&self, fields: &mut Fields, shape: Place) -> Result<(usize, Element, usize), Fault> {
        let after = fields.text("after")?;
        let (number, element) = self.target(fields)?;
        let source = elements::source(&self.desk.project, &element);
        let offset = match &after {
            Some(after) => {
                let count =
                    if after.is_empty() { 0 } else { source.matches(after.as_str()).count() };
                if count != 1 {
                    let hint = format!("after が {count} か所にある。1か所に決まる文字にする");
                    return Err(Fault::new("from", hint));
                }
                source.find(after.as_str()).unwrap_or(0) + after.len()
            }
            None if element.kind == Kind::Paragraph => before_stop(source),
            None => return Err(Fault::new("field", "段落でない要素には after が要る")),
        };
        let at = element.span.start + offset;
        let project = &self.desk.project;
        let gone = || Fault::new("gone", "要素がない");
        let (document, index) =
            project.document(&element.file).zip(project.index(&element.file)).ok_or_else(gone)?;
        insert::check(document, &index, at, shape)?;
        if url::is_inside(&index, at) {
            return Err(Fault::new("place", "URL の中には入れられない"));
        }
        Ok((number, element, at))
    }

    pub(super) fn url(&mut self, fields: &mut Fields) -> Result<Change, Fault> {
        let written = fields.need("url")?;
        let text = fields.text("text")?;
        let (number, element, at) = self.inline(fields, Place::Inline)?;
        fields.finish()?;
        let address = url::only_url(&written)
            .ok_or_else(|| Fault::new("field", "url は https:// から始まるもの"))?;
        let mut change = Change::default();
        let (command, package) = place::url_command(&self.desk.profile, &self.desk.facts);
        let body = match text {
            Some(text) => {
                change.packages.insert("hyperref".into());
                let text = self.prose(&mut change, &text, true)?;
                url::text_for(Mode::Link, address, &text, &command)
            }
            None => {
                change.packages.extend(package);
                url::text_for(Mode::Show, address, "", &command)
            }
        };
        change.edit(&element.file, Edit::insert(at, body));
        change.result = Outcome::Kept(number);
        Ok(change)
    }

    pub(super) fn cite(&mut self, fields: &mut Fields) -> Result<Change, Fault> {
        let keys = fields.array("keys")?.ok_or_else(|| Fault::new("field", "keys がない"))?;
        let mut names = Vec::new();
        for key in keys {
            let key = key.as_str().ok_or_else(|| Fault::new("field", "keys は文字の並び"))?;
            // `bib:` は、ラベルと同じ名前の文献を指す ID に付く。
            let known = self.track(key).ok().and_then(|n| self.element_at(&self.tracks[n]));
            let work = known.filter(|element| element.kind == Kind::Work).and_then(|e| e.label);
            names.push(match work {
                Some(work) => work,
                None if key.starts_with('@') => return Err(Fault::new("skipped", "")),
                None => {
                    bibliography::check_key(key)?;
                    key.to_owned()
                }
            });
        }
        if names.is_empty() {
            return Err(Fault::new("field", "keys が空"));
        }
        let (number, element, at) = self.inline(fields, Place::Reference)?;
        fields.finish()?;
        let command = place::cite_command(&self.desk.profile, &self.desk.facts);
        let mut change = Change::default();
        let body = format!("\\{command}{{{}}}", names.join(","));
        change.edit(&element.file, Edit::insert(at, body));
        change.result = Outcome::Kept(number);
        Ok(change)
    }

    // ---- 参考文献 ----

    /// 文献の文字。`text` か、`kind` ごとの項目から作る。
    fn work(&self, change: &mut Change, fields: &mut Fields) -> Result<Option<String>, Fault> {
        use bibliography::Kind::{Article, Book, Web};
        if let Some(text) = fields.text("text")? {
            let text = self.prose(change, &text, true)?;
            if text.is_empty() {
                return Err(Fault::new("field", "text が空"));
            }
            return Ok(Some(text));
        }
        let Some(kind) = fields.choice("kind", &["book", "article", "web"])? else {
            return Ok(None);
        };
        let (kind, names): (_, &[&'static str]) = match kind {
            "book" => (Book, &["author", "title", "publisher", "year"]),
            "article" => (Article, &["author", "title", "journal", "volume", "pages", "year"]),
            _ => (Web, &["author", "title", "url", "visited"]),
        };
        let mut values = Vec::new();
        for name in names {
            let value = fields.need(name)?;
            values.push(if *name == "url" {
                let address = url::only_url(&value);
                address
                    .ok_or_else(|| Fault::new("field", "url は https:// から始まるもの"))?
                    .to_owned()
            } else {
                self.prose(change, &value, true)?
            });
        }
        let (command, package) = place::url_command(&self.desk.profile, &self.desk.facts);
        if kind == Web {
            change.packages.extend(package);
        }
        let style = bibliography::style_in(&self.desk.project, self.desk.punctuation());
        Ok(Some(style.compose(kind, &values, &command)))
    }

    pub(super) fn bib(&mut self, fields: &mut Fields) -> Result<Change, Fault> {
        let mut change = Change::default();
        let body = self.work(&mut change, fields)?;
        let key = fields.text("key")?;
        let project = &self.desk.project;
        if !fields.has("id") {
            fields.finish()?;
            let body = body.ok_or_else(|| Fault::new("field", "text か kind がない"))?;
            let paths = project.reachable();
            let outside = paths.iter().flat_map(|path| project.relations_of(path));
            if outside.into_iter().any(|relation| relation.kind == RelationKind::Bibliography) {
                let hint = "この文書は .bib を使う。.bib は直せないので、手で足してもらう";
                return Err(Fault::new("kind", hint));
            }
            let kind = bibliography::Kind::Other;
            let key = key.unwrap_or_default();
            let (file, edit, _) = bibliography::add_to(project, kind, &key, &body)?;
            let start = edit.text.find("\\bibitem").unwrap_or(0);
            let end = edit.text[start..].find('\n').map_or(edit.text.len(), |at| start + at);
            let at = edit.range.start;
            change.edit_outside(&file, edit);
            change.result = Outcome::Made(file, at, start..end);
            return Ok(change);
        }
        let (number, element) = self.target(fields)?;
        fields.finish()?;
        let gone = || Fault::new("gone", "要素がない");
        let (document, index) =
            project.document(&element.file).zip(project.index(&element.file)).ok_or_else(gone)?;
        let items = bibliography::items(document.text(), &index);
        let item = items
            .iter()
            .find(|item| item.span.start == element.span.start && element.kind == Kind::Work)
            .ok_or_else(|| Fault::new("kind", "参考文献ではない"))?;
        if let Some(body) = body
            && let Some(edit) = bibliography::rewrite(document.text(), item, &body)?
        {
            change.edit(&element.file, edit);
        }
        if let Some(key) = key.filter(|key| *key != item.key) {
            bibliography::check_key(&key)?;
            let known = self.start.list.iter().filter(|element| element.kind == Kind::Work);
            if known.into_iter().any(|work| work.label.as_deref() == Some(&*key)) {
                return Err(Fault::new("label", "この名前の文献はもうある").of(key));
            }
            change.edit(&element.file, Edit::new(item.key_span.clone(), key.clone()));
            for path in project.reachable() {
                let Some(index) = project.index(&path) else { continue };
                for named in index.citations.iter().filter(|named| named.name == item.key) {
                    change.edit_outside(&path, Edit::new(named.name_span.clone(), key.clone()));
                }
            }
        }
        change.result = Outcome::Kept(number);
        Ok(change)
    }

    // ---- 数式 ----

    pub(super) fn math(&mut self, fields: &mut Fields) -> Result<Change, Fault> {
        let shape = match fields.choice("shape", &["numbered", "display", "aligned"])? {
            Some("numbered") => Some(Shape::Numbered),
            Some("display") => Some(Shape::Display),
            Some(_) => Some(Shape::Aligned),
            None => None,
        };
        let (tex, label) = (fields.text("tex")?, fields.text("label")?);
        let mut change = Change::default();
        let tex = match tex {
            Some(tex) => Some(change.take(gate::formula(self.desk, &tex)?)),
            None => None,
        };
        if fields.has("at") {
            let tex = tex.ok_or_else(|| Fault::new("field", "tex がない"))?;
            let spot = self.spot(fields, false)?;
            fields.finish()?;
            let guess = if several(self.desk, &tex) {
                Shape::Aligned
            } else if label.is_some() {
                Shape::Numbered
            } else {
                Shape::Display
            };
            let shape = shape.unwrap_or(guess);
            let label = label.map(|label| gate::label(self.desk, &label)).transpose()?;
            let body = self.formula(&mut change, shape, &tex, label.as_deref())?;
            self.place_tight(&mut change, &spot, &body)?;
            return Ok(change);
        }
        let (number, element) = self.target(fields)?;
        fields.finish()?;
        if element.kind != Kind::Equation {
            return Err(Fault::new("kind", format!("数式ではない（{}）", element.kind.name())));
        }
        let source = elements::source(&self.desk.project, &element).replace("\r\n", "\n");
        let document = Document::from_text(&source);
        let index = Index::build(&document, self.desk.project.syntax());
        let math = index.math.iter().find(|math| math.span.start == 0);
        let math = math.ok_or_else(|| Fault::new("kind", "この数式は変えられない"))?;
        let name = math.environment.map(|number| index.environments[number].name.as_str());
        let mut formula = Formula::read(&source, math, name);
        let new = match label.filter(|label| element.label.as_ref() != Some(label)) {
            Some(label) => {
                let label = gate::label(self.desk, &label)?;
                if let Some(old) = &element.label {
                    self.rename(&mut change, old, &label, Some(&element));
                }
                Some(label)
            }
            None => None,
        };
        let label = new.clone().or_else(|| element.label.clone());
        let bare = math.kind == MathKind::Display || name.is_some_and(|name| name.ends_with('*'));
        let shape = shape.or((bare && new.is_some()).then_some(Shape::Numbered));
        if let Some(tex) = &tex {
            // 環境の名前を残して、中身だけを替える。
            let inner = &source[math.body.clone()];
            let lead = if inner.contains('\n') || tex.contains('\n') { "\n  " } else { " " };
            let tail = if lead == " " { " " } else { "\n" };
            let label = element.label.as_ref().map(|old| {
                format!(
                    "\\label{{{}}}",
                    if new.is_some() { label.as_ref().unwrap_or(old) } else { old }
                )
            });
            let body = format!("{}{lead}{tex}{tail}", label.unwrap_or_default());
            let text = format!("{}{body}{}", &source[..math.body.start], &source[math.body.end..]);
            let document = Document::from_text(&text);
            let index = Index::build(&document, self.desk.project.syntax());
            let math = index.math.iter().find(|math| math.span.start == 0);
            let math = math.ok_or_else(|| Fault::new("brace", "数式が閉じていない"))?;
            let name = math.environment.map(|number| index.environments[number].name.as_str());
            formula = Formula::read(&text, math, name);
        }
        if let Some(shape) = shape {
            formula.set_shape(shape, "\n");
        }
        if new.is_some() {
            formula.set_label(label.as_deref());
        }
        if element.label.is_some() && formula.label().is_none() {
            return Err(Fault::new("label", "ラベルのある数式から、番号は外せない"));
        }
        change.packages.extend(formula.packages().into_iter().map(str::to_owned));
        let text = self.with_newline(&element.file, &formula.write());
        if text != elements::source(&self.desk.project, &element) {
            change.edit(&element.file, Edit::new(element.span.clone(), text));
        }
        change.result = Outcome::Kept(number);
        Ok(change)
    }

    fn formula(
        &self,
        change: &mut Change,
        shape: Shape,
        tex: &str,
        label: Option<&str>,
    ) -> Result<String, Fault> {
        let (open, close) = match shape {
            Shape::Numbered => ("\\begin{equation}", "\\end{equation}"),
            Shape::Aligned => ("\\begin{align}", "\\end{align}"),
            _ => ("\\[", "\\]"),
        };
        if label.is_some() && open == "\\[" {
            return Err(Fault::new("field", "label を付けるなら shape は numbered か aligned"));
        }
        let label = label.map(|label| format!("\\label{{{label}}}")).unwrap_or_default();
        let text = format!("{open}{label}\n  {tex}\n{close}");
        let document = Document::from_text(&text);
        let index = Index::build(&document, self.desk.project.syntax());
        let math = index.math.first().ok_or_else(|| Fault::new("brace", "数式が閉じていない"))?;
        let name = math.environment.map(|number| index.environments[number].name.as_str());
        let formula = Formula::read(&text, math, name);
        change.packages.extend(formula.packages().into_iter().map(str::to_owned));
        Ok(text)
    }

    // ---- 直し方 ----

    pub(super) fn fix(&mut self, fields: &mut Fields) -> Result<Change, Fault> {
        let id = fields.need("id")?;
        fields.finish()?;
        let fix = self.find_fix(&id).ok_or_else(|| {
            Fault::new("stale", "この直し方はもう使えない。check で確かめる").of(&*id)
        })?;
        let mut change = Change::default();
        change.packages.extend(fix.package);
        let first = fix.edits.iter().next().and_then(|(file, edits)| {
            Some((file.clone(), edits.iter().map(|edit| edit.range.start).min()?))
        });
        for (file, edits) in fix.edits {
            for edit in edits {
                change.edit_outside(&file, edit);
            }
        }
        let holder = first.and_then(|(file, at)| {
            self.tracks.iter().position(|track| {
                track.alive && track.file == file && track.span.start <= at && at <= track.span.end
            })
        });
        change.result = holder.map_or(Outcome::Gone, Outcome::Kept);
        Ok(change)
    }

    fn find_fix(&self, id: &str) -> Option<Fix> {
        let mut found = self.desk.check();
        // 組んだ記録からわかった問題は、本文が変わると場所がずれる。最初の操作でだけ使える。
        if self.results.iter().all(Option::is_none) {
            found.extend(self.desk.measured.iter().cloned());
        }
        let all = fixes(self.desk, &found);
        all.into_iter().find(|(_, known, _)| known == id).map(|(_, _, fix)| fix)
    }
}

/// 一番外側に、列か行の区切りがあるか。
fn several(desk: &Desk, tex: &str) -> bool {
    let text = format!("${tex}$");
    let index = Index::build(&Document::from_text(&text), desk.project.syntax());
    let outer =
        |at: usize| !index.environments.iter().any(|e| e.span.start <= at && at < e.span.end);
    let mut at = 0;
    while let Some(found) = text[at..].find("\\\\").map(|found| at + found) {
        if outer(found) {
            return true;
        }
        at = found + 2;
    }
    text.match_indices('&').any(|(at, _)| outer(at) && !text[..at].ends_with('\\'))
}

/// 問題ごとの直し方。場所の番号によらず、同じ直し方なら同じ ID になる。
pub fn fixes(desk: &Desk, found: &[Diagnostic]) -> Vec<(usize, String, Fix)> {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut all = Vec::new();
    for (number, problem) in found.iter().enumerate() {
        for fix in desk.with_rules(|rules| rules.fixes(problem)) {
            let mut parts = vec![problem.rule.as_str(), fix.label.as_str()];
            for (file, edits) in &fix.edits {
                parts.push(file);
                let text = desk.project.document(file).map_or("", |document| document.text());
                for edit in edits {
                    parts.push(text.get(edit.range.clone()).unwrap_or_default());
                    parts.push(&edit.text);
                }
            }
            let mut id = format!("k{}", elements::short(&parts, 5));
            let nth = counts.entry(id.clone()).or_default();
            *nth += 1;
            if *nth > 1 {
                id += &format!("~{nth}");
            }
            all.push((number, id, fix));
        }
    }
    all
}
