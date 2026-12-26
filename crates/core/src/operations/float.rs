//! 図・表・コード・フローチャート。題・ラベル・置き方・間隔は、どれも同じ項目で変える。

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use crate::chart::{self, Drawn};
use crate::code::{self, Copied, Language, Look};
use crate::document::{Document, Edit};
use crate::elements::{self, Element, Kind};
use crate::figure::{self, Size};
use crate::fixes;
use crate::flow::{self, Flow, Next, Shape};
use crate::gate::{self, Fault};
use crate::index::{Index, Span, Syntax};
use crate::outline;
use crate::place;
use crate::rules::{CodeBackend, Placement};
use crate::table::{self, Align, Change as Cells};

use super::{Change, Fields, Outcome, Run};

pub(super) const FIG: &str = "図を入れる・変える\n\
    {\"op\":\"fig\",\"at\":\"after:p4f1c\",\"file\":\"img/a.png\",\"caption\":\"…\",\"label\":\"fig:a\",\"width\":80}\n\
    {\"op\":\"fig\",\"id\":\"fig:a\",\"width\":\"8cm\",\"space\":[5,0],\"place\":\"fixed\"}\n\
    file: 文書フォルダにある画像。width: 本文の幅の %・\"8cm\"・\"x0.5\"（倍率）\n\
    共通（fig table code flow）caption・label、place: near fixed barrier、space: 題の [上,下] の間隔（pt）";
pub(super) const TABLE: &str = "表を作る・変える\n\
    {\"op\":\"table\",\"at\":\"after:p4f1c\",\"rows\":[[\"a\",\"b\"],[\"1\",\"2\"]],\"align\":\"lr\",\"lines\":\"grid\",\"caption\":\"…\",\"label\":\"tab:a\"}\n\
    {\"op\":\"table\",\"id\":\"tab:a\",\"set\":{\"B3\":\"…\"},\"add_rows\":[[\"3\",\"4\"]],\"after_row\":2,\"del_rows\":[4],\"add_cols\":[[\"見出し\",\"…\"]],\"after_col\":\"A\",\"del_cols\":[\"C\"],\"align\":\"lcr\"}\n\
    行と列の番号は、変える前のもの。after_row・after_col を省くと最後、0 なら最初。lines: grid none";
pub(super) const CODE: &str = "ファイルのコードを載せる・変える\n\
    {\"op\":\"code\",\"at\":\"after:p4f1c\",\"file\":\"src/a.c\",\"lines\":\"3-20\",\"caption\":\"…\",\"label\":\"fig:a\"}\n\
    {\"op\":\"code\",\"id\":\"fig:a\",\"lines\":\"5-9\",\"look\":\"color\",\"numbers\":true,\"frame\":true,\"size\":\"small\"}\n\
    look: report color mono。見た目は同じ言語のコードすべてに効く。写したコードは、元のファイルに合わせ直す";
pub(super) const FLOW: &str = "フローチャートを作る・変える（id なら steps は全部を渡す。いまの手順は show で見る）\n\
    {\"op\":\"flow\",\"at\":\"after:p4f1c\",\"caption\":\"…\",\"steps\":[{\"shape\":\"terminal\",\"text\":\"開始\"},\n\
     {\"id\":\"q\",\"shape\":\"decision\",\"text\":\"x > 0?\",\"no\":\"e\"},{\"text\":\"処理\",\"next\":\"q\"},{\"id\":\"e\",\"shape\":\"terminal\",\"text\":\"終了\"}]}\n\
    shape: process（省略時） decision terminal data routine。next・yes・no: 行き先の id（省くと次の手順。no は必須）\n\
    labels: 判断の2つの矢印の文字。column: 右へずらす列（0から）";

/// 要素だけを取り出して、いくつかの変更を順に当てる。最後に1つの編集にまとめる。
struct Scratch {
    document: Document,
    syntax: Syntax,
}

impl Scratch {
    fn new(document: &Document, text: &str, syntax: &Syntax) -> Self {
        let document =
            Document::new(text.to_owned(), document.encoding(), document.verbatim().clone());
        Self { document, syntax: syntax.clone() }
    }

    fn step<E: Into<Fault>>(
        &mut self,
        change: impl FnOnce(&Document, &Index) -> Result<Vec<Edit>, E>,
    ) -> Result<(), Fault> {
        let index = Index::build(&self.document, &self.syntax);
        let edits = change(&self.document, &index).map_err(Into::into)?;
        self.document.apply(edits, "").map_err(|_| Fault::new("broken", "変更を当てられない"))?;
        Ok(())
    }
}

/// core のほかの部分が返す、短い理由。
impl From<&str> for Fault {
    fn from(reason: &str) -> Self {
        Self::new("place", reason)
    }
}

impl From<String> for Fault {
    fn from(reason: String) -> Self {
        Self::new("place", reason)
    }
}

/// 変わった所だけの編集。
fn narrowed(start: usize, old: &str, new: &str) -> Option<Edit> {
    if old == new {
        return None;
    }
    let head: usize =
        old.chars().zip(new.chars()).take_while(|(a, b)| a == b).map(|(a, _)| a.len_utf8()).sum();
    let (left, right) = (&old[head..], &new[head..]);
    let tail: usize = left
        .chars()
        .rev()
        .zip(right.chars().rev())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .sum();
    let span = start + head..start + old.len() - tail;
    Some(Edit::new(span, &right[..right.len() - tail]))
}

fn width(written: &str) -> Result<Size, Fault> {
    let wrong = || Fault::new("field", "width は 1〜100（%）・\"8cm\"・\"x0.5\"");
    let number = |text: &str, limit: f32| {
        let value = text.trim().parse::<f32>().ok();
        value.filter(|value| *value > 0. && *value <= limit).ok_or_else(wrong)
    };
    if let Some(times) = written.strip_prefix('x') {
        return Ok(Size::Scale(number(times, 100.)?));
    }
    if let Some(length) = written.strip_suffix("cm") {
        return Ok(Size::Centimeters(number(length, 100.)?));
    }
    if let Some(length) = written.strip_suffix("mm") {
        return Ok(Size::Centimeters(number(length, 1000.)? / 10.));
    }
    Ok(Size::Relative(number(written.trim_end_matches('%'), 100.)? / 100.))
}

/// `B3` を、行と列の番号（0 から）にする。
fn cell(name: &str) -> Option<(usize, usize)> {
    let split = name.find(|c: char| !c.is_ascii_uppercase())?;
    let row: usize = name[split..].parse().ok()?;
    Some((row.checked_sub(1)?, column(&name[..split])?))
}

fn column(name: &str) -> Option<usize> {
    let letters =
        !name.is_empty() && name.len() <= 2 && name.bytes().all(|b| b.is_ascii_uppercase());
    letters.then(|| name.bytes().fold(0, |sum, b| sum * 26 + usize::from(b - b'A') + 1) - 1)
}

fn aligns(written: &str) -> Result<Vec<Align>, Fault> {
    let all: Option<Vec<Align>> = written
        .chars()
        .map(|c| match c {
            'l' => Some(Align::Left),
            'c' => Some(Align::Center),
            'r' => Some(Align::Right),
            _ => None,
        })
        .collect();
    all.filter(|all| !all.is_empty()).ok_or_else(|| Fault::new("field", "align は \"lcr\" の形"))
}

/// 図表に共通の項目。
#[derive(Default)]
struct Common {
    caption: Option<String>,
    label: Option<String>,
    place: Option<Placement>,
    space: Option<(f32, f32)>,
}

impl Run<'_> {
    fn common(&self, fields: &mut Fields) -> Result<Common, Fault> {
        let place = fields.choice("place", Placement::NAMES)?.and_then(Placement::parse);
        let space = match fields.array("space")? {
            None => None,
            Some(all) => {
                let all: Option<Vec<f32>> =
                    all.iter().map(|value| value.as_f64().map(|value| value as f32)).collect();
                match all.as_deref() {
                    Some([above, below]) if above.abs() <= 100. && below.abs() <= 100. => {
                        Some((*above, *below))
                    }
                    _ => return Err(Fault::new("field", "space は [上,下]。-100 から 100 の数")),
                }
            }
        };
        Ok(Common { caption: fields.text("caption")?, label: fields.text("label")?, place, space })
    }

    /// 置き方の指定と、要るパッケージ。
    fn placement(&self, method: Placement) -> Result<(String, Option<String>), Fault> {
        let mut known = figure::placements(&self.desk.profile, &self.desk.facts);
        known.remove(&method).ok_or_else(|| {
            let names: Vec<&str> = known.keys().map(|method| method.name()).collect();
            Fault::new("rule", format!("この文書で使える place は {}", names.join("・")))
        })
    }

    fn new_label(&self, label: Option<&String>, prefix: &str, name: &str) -> Result<String, Fault> {
        match label {
            Some(label) => gate::label(self.desk, label),
            None => Ok(figure::free_label(prefix, name, &self.desk.labels())),
        }
    }

    /// 題のある図表の形にして入れる。
    fn framed(
        &self,
        change: &mut Change,
        common: &Common,
        frame: (&str, &str, &str),
        body: &str,
        fields: &mut Fields,
    ) -> Result<(), Fault> {
        let (environment, prefix, name) = frame;
        let spot = self.spot(fields, false)?;
        fields.finish()?;
        let (option, package) = self.placement(common.place.unwrap_or(Placement::Near))?;
        change.packages.extend(package);
        let caption = common.caption.as_deref().unwrap_or_default();
        let caption = self.prose(change, caption, true)?;
        let label = self.new_label(common.label.as_ref(), prefix, name)?;
        let (profile, facts) = (&self.desk.profile, &self.desk.facts);
        let above = fixes::caption_above(profile, facts, environment, environment == "table");
        let title = format!("  \\caption{{{caption}}}\\label{{{label}}}\n");
        let (first, second) = if above { (&*title, body) } else { (body, &*title) };
        let mut text = format!(
            "\\begin{{{environment}}}[{option}]\n  \\centering\n{first}{second}\\end{{{environment}}}"
        );
        if let Some(space) = common.space {
            self.set_space(&mut text, space)?;
        }
        if common.place == Some(Placement::Barrier) {
            text += "\n\\FloatBarrier";
        }
        self.place(change, &spot, &text)
    }

    fn set_space(&self, text: &mut String, space: (f32, f32)) -> Result<(), Fault> {
        let caption = self.desk.facts.packages.iter().any(|name| name == "caption");
        let syntax = self.desk.project.syntax();
        let mut scratch = Scratch::new(&Document::from_text(text), text, syntax);
        scratch.step::<Fault>(|document, index| {
            Ok(figure::set_spacing(document.text(), index, 0, space, caption, "\n"))
        })?;
        *text = scratch.document.text().to_owned();
        Ok(())
    }

    /// 前からある図表に、共通の項目と `more` の変更を当てる。
    fn adjust(
        &self,
        change: &mut Change,
        (number, element): (usize, &Element),
        common: Common,
        more: impl FnOnce(&mut Scratch) -> Result<(), Fault>,
    ) -> Result<(), Fault> {
        let project = &self.desk.project;
        let gone = || Fault::new("gone", "要素がない");
        let document = project.document(&element.file).ok_or_else(gone)?;
        let source = &document.text()[element.span.clone()];
        let newline = document.newline();
        let mut scratch = Scratch::new(document, source, project.syntax());
        more(&mut scratch)?;
        let floats = element.environment.is_some() && {
            let known = project.syntax();
            let index = Index::build(&scratch.document, known);
            index.environments.first().is_some_and(|environment| {
                known.figures.contains(&environment.name)
                    || known.tables.contains(&environment.name)
            })
        };
        let Common { caption, label, place, space } = common;
        if !floats && (caption.is_some() || label.is_some() || place.is_some() || space.is_some()) {
            let hint = "図表の環境（figure・table）の中にない。題やラベルは付けられない";
            return Err(Fault::new("kind", hint));
        }
        if let Some(caption) = caption {
            let caption = self.prose(change, &caption, true)?;
            scratch.step::<Fault>(|_, index| {
                let call = index.captions.iter().find(|call| call.environment == Some(0));
                let argument = call.and_then(|call| call.required(0));
                Ok(vec![match argument {
                    Some(argument) => Edit::new(argument.span.clone(), caption),
                    None => {
                        let body = index.environments[0].body.clone();
                        Edit::insert(body.end, format!("  \\caption{{{caption}}}{newline}"))
                    }
                }])
            })?;
        }
        if let Some(label) = label
            && element.label.as_deref() != Some(&label)
        {
            let label = gate::label(self.desk, &label)?;
            match &element.label {
                Some(old) => {
                    self.rename(change, old, &label, Some(element));
                    scratch.step::<Fault>(|_, index| Ok(renamed(index, old, &label)))?;
                }
                None => scratch
                    .step(|_, index| outline::add_label(index, 0, &label).map(|edit| vec![edit]))?,
            }
        }
        if let Some(space) = space {
            let caption = self.desk.facts.packages.iter().any(|name| name == "caption");
            scratch.step::<Fault>(|document, index| {
                Ok(figure::set_spacing(document.text(), index, 0, space, caption, newline))
            })?;
        }
        if let Some(method) = place {
            let choice = self.placement(method)?;
            change.packages.extend(choice.1.clone());
            if method == Placement::Barrier {
                let index = project.index(&element.file).ok_or_else(gone)?;
                let environment = element.environment.ok_or_else(gone)?;
                let text = document.text();
                for edit in figure::place(text, &index, environment, method, &choice, newline) {
                    change.edit_outside(&element.file, edit);
                }
            } else {
                scratch.step::<Fault>(|document, index| {
                    Ok(figure::place(document.text(), index, 0, method, &choice, newline))
                })?;
            }
        }
        if let Some(edit) = narrowed(element.span.start, source, scratch.document.text()) {
            change.edit(&element.file, edit);
        }
        change.result = Outcome::Kept(number);
        Ok(())
    }

    /// ほかの場所にある、同じ名前のラベルと参照を変える。`except` の中は触らない。
    pub(super) fn rename(
        &self,
        change: &mut Change,
        old: &str,
        new: &str,
        except: Option<&Element>,
    ) {
        let project = &self.desk.project;
        for path in project.reachable() {
            let Some(index) = project.index(&path) else { continue };
            for edit in renamed(&index, old, new) {
                let own = except.is_some_and(|element| {
                    element.file == path
                        && element.span.start <= edit.range.start
                        && edit.range.end <= element.span.end
                });
                if !own {
                    change.edit_outside(&path, edit);
                }
            }
        }
    }

    // ---- 図 ----

    pub(super) fn figure(&mut self, fields: &mut Fields) -> Result<Change, Fault> {
        let common = self.common(fields)?;
        let size = fields.text("width")?.map(|written| width(&written)).transpose()?;
        let mut change = Change::default();
        if fields.has("at") {
            let file = gate::file(self.desk, &fields.need("file")?, true)?;
            if common.caption.is_none() {
                return Err(Fault::new("field", "caption がない"));
            }
            change.packages.insert("graphicx".into());
            let option = match size.unwrap_or(Size::Relative(0.8)) {
                Size::Relative(part) => format!("width={part}\\linewidth"),
                Size::Centimeters(length) => format!("width={length}cm"),
                Size::Scale(times) => format!("scale={times}"),
            };
            let path = self.desk.project.written(&file);
            let body = format!("  \\includegraphics[{option}]{{{path}}}\n");
            self.framed(&mut change, &common, ("figure", "fig", &file), &body, fields)?;
            return Ok(change);
        }
        let file = fields.text("file")?;
        let (number, element) = self.target(fields)?;
        fields.finish()?;
        if !element.kind.is_float() || element.kind == Kind::Table {
            return Err(Fault::new("kind", format!("図ではない（{}）", element.kind.name())));
        }
        let file = file.map(|file| gate::file(self.desk, &file, true)).transpose()?;
        let path = file.map(|file| self.desk.project.written(&file));
        self.adjust(&mut change, (number, &element), common, |scratch| {
            if path.is_none() && size.is_none() {
                return Ok(());
            }
            scratch.step::<Fault>(|document, index| {
                let [image] = index.images.as_slice() else {
                    return Err(Fault::new("kind", "画像が1つの図だけ、画像と大きさを変えられる"));
                };
                let mut edits = Vec::new();
                if let Some(size) = size {
                    edits.push(figure::resize(document.text(), image, size, true));
                }
                if let (Some(path), Some(argument)) = (path, image.required(0)) {
                    edits.push(Edit::new(argument.span.clone(), path));
                }
                Ok(edits)
            })
        })?;
        Ok(change)
    }

    // ---- 表 ----

    /// セルの文字。値は文字か数。
    fn cells(&self, change: &mut Change, row: &Value) -> Result<Vec<String>, Fault> {
        let wrong = || Fault::new("field", "行と列は、文字の並び");
        let mut out = Vec::new();
        for value in row.as_array().ok_or_else(wrong)? {
            let text = match value {
                Value::String(text) => text.clone(),
                Value::Number(number) => number.to_string(),
                Value::Null => String::new(),
                _ => return Err(wrong()),
            };
            out.push(self.prose(change, &text, true)?);
        }
        Ok(out)
    }

    fn rows(
        &self,
        change: &mut Change,
        all: Option<&Vec<Value>>,
    ) -> Result<Vec<Vec<String>>, Fault> {
        all.into_iter().flatten().map(|row| self.cells(change, row)).collect()
    }

    pub(super) fn table(&mut self, fields: &mut Fields) -> Result<Change, Fault> {
        let common = self.common(fields)?;
        let align = fields.text("align")?.map(|written| aligns(&written)).transpose()?;
        let mut change = Change::default();
        if fields.has("at") {
            let rows = fields.array("rows")?.ok_or_else(|| Fault::new("field", "rows がない"))?;
            let rows = self.rows(&mut change, Some(rows))?;
            let grid = fields.choice("lines", &["grid", "none"])? != Some("none");
            let count = rows.first().map_or(0, Vec::len);
            if count == 0 || rows.iter().any(|row| row.len() != count) {
                return Err(Fault::new("field", "rows が空か、列の数がそろっていない"));
            }
            let align = align.unwrap_or_else(|| vec![Align::Center; count]);
            if align.len() != count {
                return Err(Fault::new("field", format!("align は {count} 列ぶん書く")));
            }
            if common.caption.is_none() {
                return Err(Fault::new("field", "caption がない"));
            }
            let letters: Vec<&str> = align
                .iter()
                .map(|align| match align {
                    Align::Left => "l",
                    Align::Center => "c",
                    Align::Right => "r",
                })
                .collect();
            let (spec, rule) = if grid {
                (format!("|{}|", letters.join("|")), "    \\hline\n")
            } else {
                (letters.concat(), "")
            };
            let mut body = format!("  \\begin{{tabular}}{{{spec}}}\n{rule}");
            for row in rows {
                body += &format!("    {} \\\\\n{rule}", row.join(" & "));
            }
            body += "  \\end{tabular}\n";
            let name = common.label.clone().unwrap_or_default();
            let name = if name.is_empty() { "table".to_owned() } else { name };
            self.framed(&mut change, &common, ("table", "tab", &name), &body, fields)?;
            return Ok(change);
        }
        let set = fields.object("set")?;
        let rows = fields.array("add_rows")?;
        let columns = fields.array("add_cols")?;
        let (after_row, after_column) = (fields.text("after_row")?, fields.text("after_col")?);
        let (no_rows, no_columns) = (fields.array("del_rows")?, fields.array("del_cols")?);
        let (number, element) = self.target(fields)?;
        fields.finish()?;
        if element.kind != Kind::Table {
            return Err(Fault::new("kind", format!("表ではない（{}）", element.kind.name())));
        }
        let mut steps: Vec<Cells> = Vec::new();
        for (name, text) in set.into_iter().flatten() {
            let (row, column) = cell(name)
                .ok_or_else(|| Fault::new("field", "セルは B3 の形").of(name.as_str()))?;
            let text = self.cells(&mut change, &json!([text]))?.remove(0);
            steps.push(Cells::Cell { row, column, text });
        }
        let rows = self.rows(&mut change, rows)?;
        let columns = self.rows(&mut change, columns)?;
        let table = self.grid(&element)?;
        let (height, width) = (table.rows.len(), table.columns.len());
        for (column, align) in align.into_iter().flatten().enumerate() {
            // すでにその配置なら、何もしない。
            if table.columns.get(column).is_none_or(|known| known.align() != Some(align)) {
                steps.push(Cells::Align { column, align });
            }
        }
        // 消すのは後ろから。足した後の番号へずらす。
        let wrong = |key: &str| Fault::new("field", format!("{key} の場所が表にない"));
        let read_row = |text: &str| text.parse::<usize>().ok().filter(|row| *row <= height);
        let read_column = |text: &str| match text {
            "0" => Some(0),
            name => column(name).map(|column| column + 1).filter(|column| *column <= width),
        };
        let at = match after_row {
            Some(row) => read_row(&row).ok_or_else(|| wrong("after_row"))?,
            None => height,
        };
        for (n, row) in rows.iter().enumerate() {
            if row.len() != width {
                return Err(Fault::new("field", format!("add_rows の行は {width} 列")));
            }
            steps.push(Cells::InsertRow(at + n));
            for (column, text) in row.iter().enumerate().filter(|(_, text)| !text.is_empty()) {
                steps.push(Cells::Cell { row: at + n, column, text: text.clone() });
            }
        }
        let mut gone = Vec::new();
        for value in no_rows.into_iter().flatten() {
            let row =
                value.as_u64().map(|row| row as usize).filter(|row| 0 < *row && *row <= height);
            let row = row.ok_or_else(|| wrong("del_rows"))? - 1;
            gone.push(if row >= at { row + rows.len() } else { row });
        }
        gone.sort_unstable();
        gone.dedup();
        steps.extend(gone.into_iter().rev().map(Cells::DeleteRow));
        if !columns.is_empty() && (!rows.is_empty() || no_rows.is_some()) {
            return Err(Fault::new("field", "行の増減と列の追加は、別の操作に分ける"));
        }
        let at = match after_column {
            Some(column) => read_column(&column).ok_or_else(|| wrong("after_col"))?,
            None => width,
        };
        for (n, column) in columns.iter().enumerate() {
            if column.len() != height {
                return Err(Fault::new("field", format!("add_cols の列は {height} 行")));
            }
            steps.push(Cells::InsertColumn(at + n));
            for (row, text) in column.iter().enumerate().filter(|(_, text)| !text.is_empty()) {
                steps.push(Cells::Cell { row, column: at + n, text: text.clone() });
            }
        }
        let mut gone = Vec::new();
        for value in no_columns.into_iter().flatten() {
            let found = value.as_str().and_then(column).filter(|column| *column < width);
            let found = found.ok_or_else(|| wrong("del_cols"))?;
            gone.push(if found >= at { found + columns.len() } else { found });
        }
        gone.sort_unstable();
        gone.dedup();
        steps.extend(gone.into_iter().rev().map(Cells::DeleteColumn));
        self.adjust(&mut change, (number, &element), common, |scratch| {
            for step in steps {
                let syntax = scratch.syntax.clone();
                scratch.step::<Fault>(|document, index| {
                    let table = table::tables(document.text(), index).into_iter().next();
                    let table = table.ok_or_else(|| Fault::new("kind", "表がない"))?;
                    let made = table.preview(document, &syntax, &step);
                    made.map(|(edits, _)| edits).map_err(|reason| Fault::new("table", reason))
                })?;
            }
            Ok(())
        })?;
        Ok(change)
    }

    /// 要素の中の、直せる表。
    fn grid(&self, element: &Element) -> Result<table::Table, Fault> {
        let project = &self.desk.project;
        let gone = || Fault::new("gone", "要素がない");
        let (document, index) =
            project.document(&element.file).zip(project.index(&element.file)).ok_or_else(gone)?;
        let inside = |span: &Span| element.span.start <= span.start && span.end <= element.span.end;
        let mut found =
            table::tables(document.text(), &index).into_iter().filter(|table| inside(&table.span));
        match (found.next(), found.next()) {
            (Some(table), None) => match table.locked {
                Some(reason) => Err(Fault::new("table", reason)),
                None => Ok(table),
            },
            _ => Err(Fault::new("kind", "表が1つだけの要素を、直せる")),
        }
    }

    // ---- コード ----

    pub(super) fn code(&mut self, fields: &mut Fields) -> Result<Change, Fault> {
        let common = self.common(fields)?;
        let lines = fields.text("lines")?.map(|written| line_range(&written)).transpose()?;
        let look = fields.choice("look", &["report", "color", "mono"])?;
        let (numbers, frame) = (fields.flag("numbers")?, fields.flag("frame")?);
        let size = fields.choice("size", &["small", "footnotesize", "scriptsize"])?;
        let styled = look.is_some() || numbers.is_some() || frame.is_some() || size.is_some();
        let (backend, outside) = place::code_backend(&self.desk.profile, &self.desk.facts);
        if styled && backend == CodeBackend::Minted {
            return Err(Fault::new("rule", "minted の文書では、見た目を変えられない"));
        }
        let restyle = |run: &Self, change: &mut Change, language: Language| {
            let mut style = run.style();
            match look {
                Some("color") => style.look = Look::Color,
                Some("mono") => style.look = Look::Mono,
                Some(_) => style.look = Look::Report,
                None => {}
            }
            style.numbers = numbers.unwrap_or(style.numbers);
            style.frame = frame.unwrap_or(style.frame);
            style.size = size.map_or(style.size, str::to_owned);
            run.restyle(change, language, &style)
        };
        let mut change = Change::default();
        if fields.has("at") {
            let path = gate::file(self.desk, &fields.need("file")?, false)?;
            let source = gate::read(self.desk, &path)?;
            let language = Language::of(&path);
            let style = if styled { code::style_name(language) } else { String::new() };
            let count = source.lines().count();
            if lines.as_ref().is_some_and(|lines| *lines.end() > count) {
                return Err(Fault::new("field", format!("このファイルは {count} 行")));
            }
            let written = self.desk.project.written(&path);
            let body = if outside {
                code::external(backend, &written, language, &lines, &style)
            } else {
                code::copied(backend, &path, language, &lines, &source, "\n")?
            };
            let package = if backend == CodeBackend::Listings { "listings" } else { "minted" };
            change.packages.insert(package.into());
            if styled {
                restyle(self, &mut change, language)?;
            }
            if common.caption.is_none() {
                if common.label.is_some() || common.space.is_some() || common.place.is_some() {
                    return Err(Fault::new("field", "label・space・place には caption も要る"));
                }
                let spot = self.spot(fields, false)?;
                fields.finish()?;
                self.place(&mut change, &spot, &body)?;
                return Ok(change);
            }
            // 写したコードは、字下げすると中身が変わる。
            let body = if outside { format!("  {body}\n") } else { format!("{body}\n") };
            self.framed(&mut change, &common, ("figure", "fig", &path), &body, fields)?;
            return Ok(change);
        }
        let (number, element) = self.target(fields)?;
        fields.finish()?;
        if element.kind != Kind::Code {
            return Err(Fault::new("kind", format!("コードではない（{}）", element.kind.name())));
        }
        let project = &self.desk.project;
        let source = elements::source(project, &element);
        let copied = {
            let document = Document::from_text(source);
            let index = Index::build(&document, project.syntax());
            code::copies(source, &index).into_iter().next()
        };
        let fresh = match &copied {
            Some(copied) => {
                let path = gate::file(self.desk, &copied.path, false)?;
                Some((path.clone(), gate::read(self.desk, &path)?))
            }
            None => None,
        };
        let mut language = fresh.as_ref().map(|(path, _)| Language::of(path));
        self.adjust(&mut change, (number, &element), common, |scratch| {
            scratch.step::<Fault>(|document, index| {
                let (text, newline) = (document.text(), document.newline());
                if let (Some(copied), Some((path, source))) = (copied, fresh) {
                    let lines = lines.map_or(copied.lines.clone(), Some);
                    let mark = code::mark(&copied.path, &copied.lines);
                    let new = Copied { path, lines, body: copied.body };
                    let mut edits: Vec<Edit> =
                        code::refresh(text, &new, &source, newline)?.into_iter().collect();
                    if let Some(at) = text[..new.body.start].rfind(&mark) {
                        let line = code::mark(&new.path, &new.lines);
                        edits.push(Edit::new(at..at + mark.len(), line));
                    }
                    return Ok(edits);
                }
                let call = index
                    .inputs
                    .iter()
                    .find(|call| matches!(call.name.as_str(), "lstinputlisting" | "inputminted"));
                let Some(call) = call else {
                    if lines.is_some() || styled {
                        let hint = "本文に直接書いたコード。中の文字は sub で変える";
                        return Err(Fault::new("kind", hint));
                    }
                    return Ok(Vec::new());
                };
                let path = call.arguments.iter().rfind(|argument| !argument.optional);
                let path = path.map_or("", |argument| &text[argument.span.clone()]);
                language = Some(Language::of(path));
                let option = call.optional();
                let old = option.map_or("", |option| &text[option.span.clone()]);
                let mut parts = split_options(old);
                if let Some(lines) = &lines {
                    let file = project.beside_root(path);
                    let count = gate::read(self.desk, &gate::file(self.desk, &file, false)?)?;
                    let count = count.lines().count();
                    if *lines.end() > count {
                        return Err(Fault::new("field", format!("このファイルは {count} 行")));
                    }
                    let known = ["firstline=", "lastline=", "firstnumber="];
                    parts.retain(|part| !known.iter().any(|key| part.starts_with(key)));
                    parts.push(format!("firstline={}", lines.start()));
                    parts.push(format!("lastline={}", lines.end()));
                    parts.push(format!("firstnumber={}", lines.start()));
                }
                if styled {
                    parts.retain(|part| !part.starts_with("style="));
                    parts.push(format!("style={}", code::style_name(Language::of(path))));
                }
                let new = parts.join(",");
                Ok(match option {
                    _ if new == old => Vec::new(),
                    Some(option) => vec![Edit::new(option.span.clone(), new)],
                    None => {
                        let at = call.span.start + 1 + call.name.len();
                        vec![Edit::insert(at, format!("[{new}]"))]
                    }
                })
            })
        })?;
        if styled {
            restyle(self, &mut change, language.unwrap_or(Language::Text))?;
        }
        Ok(change)
    }

    /// いまの文書の、コードの見た目。
    fn style(&self) -> code::Style {
        let project = &self.desk.project;
        let paths = project.reachable();
        let indexes: Vec<_> = paths
            .iter()
            .chain(&project.styles())
            .filter_map(|path| Some((project.document(path)?.text(), project.index(path)?)))
            .collect();
        code::document_style(indexes.iter().map(|(text, index)| (*text, &**index)))
    }

    fn restyle(
        &self,
        change: &mut Change,
        language: Language,
        style: &code::Style,
    ) -> Result<(), Fault> {
        let project = &self.desk.project;
        let gone = || Fault::new("root", "最初に読むファイルがない");
        let root = project.root().ok_or_else(gone)?.to_owned();
        let (document, index) =
            project.document(&root).zip(project.index(&root)).ok_or_else(gone)?;
        let edit = code::set_style(document.text(), &index, language, style, document.newline());
        if style.look == Look::Color {
            change.packages.insert("color".into());
        }
        change.edit_outside(&root, edit.ok_or_else(gone)?);
        Ok(())
    }

    // ---- フローチャート ----

    pub(super) fn flow(&mut self, fields: &mut Fields) -> Result<Change, Fault> {
        let common = self.common(fields)?;
        let steps = fields.array("steps")?;
        let mut change = Change::default();
        if fields.has("at") {
            let steps = steps.ok_or_else(|| Fault::new("field", "steps がない"))?;
            let flow = self.steps(&mut change, steps)?;
            if common.caption.is_none() {
                return Err(Fault::new("field", "caption がない"));
            }
            self.desk
                .with_rules(|rules| {
                    let mut edits = BTreeMap::new();
                    chart::load(rules, &mut edits).map(|()| edits)
                })
                .map_err(|reason| Fault::new("rule", reason))?
                .into_iter()
                .flat_map(|(path, edits)| edits.into_iter().map(move |edit| (path.clone(), edit)))
                .for_each(|(path, edit)| change.edit_outside(&path, edit));
            let body = format!("{}\n", flow::write(&flow, flow::Style::default(), "  ", "\n"));
            self.framed(&mut change, &common, ("figure", "fig", "flow"), &body, fields)?;
            return Ok(change);
        }
        let (number, element) = self.target(fields)?;
        fields.finish()?;
        if element.kind != Kind::Flow {
            let hint = format!("フローチャートではない（{}）", element.kind.name());
            return Err(Fault::new("kind", hint));
        }
        let flow = steps.map(|steps| self.steps(&mut change, steps)).transpose()?;
        self.adjust(&mut change, (number, &element), common, |scratch| {
            let Some(flow) = flow else { return Ok(()) };
            scratch.step::<Fault>(|document, index| {
                let (text, newline) = (document.text(), document.newline());
                let picture = index.environments.iter().find(|e| e.name == "tikzpicture");
                let span = picture.and_then(|picture| flow::locate(text, &picture.span));
                let span = span.ok_or_else(|| Fault::new("kind", "図がない"))?;
                let old = flow::read(&text[span.clone()].replace("\r\n", "\n"))
                    .map_err(|reason| Fault::new("kind", reason))?;
                let line = text[..span.start].rfind('\n').map_or(0, |at| at + 1);
                let lead = &text[line..span.start];
                let indent = if lead.trim().is_empty() { lead } else { "" };
                let drawn = Drawn { flows: std::slice::from_ref(&flow), style: old.style };
                let written = flow::write(&drawn.flows[0], drawn.style, indent, newline);
                Ok(vec![Edit::new(span, written.trim_start())])
            })
        })?;
        Ok(change)
    }

    fn steps(&self, change: &mut Change, steps: &[Value]) -> Result<Flow, Fault> {
        const SHAPES: &[&str] = &["process", "decision", "terminal", "data", "routine"];
        let mut flow = Flow::default();
        let mut names: BTreeMap<String, usize> = BTreeMap::new();
        let mut targets = Vec::new();
        for (at, step) in steps.iter().enumerate() {
            let of = |fault: Fault| Fault {
                hint: format!("steps の {} 番目：{}", at + 1, fault.hint),
                ..fault
            };
            let mut fields = Fields::new(step).map_err(of)?;
            let shape = match fields.choice("shape", SHAPES).map_err(of)? {
                Some("decision") => Shape::Decision,
                Some("terminal") => Shape::Terminal,
                Some("data") => Shape::Data,
                Some("routine") => Shape::Routine,
                _ => Shape::Process,
            };
            let text = fields.need("text").map_err(of)?;
            // 図の中の文字は、書き出すときに逃がす。数式だけは検査を通す。
            self.formulas(change, &text).map_err(of)?;
            let id = flow.insert(at, shape);
            if let Some(name) = fields.text("id").map_err(of)?
                && names.insert(name.clone(), id).is_some()
            {
                return Err(of(Fault::new("field", "id が重なっている").of(name)));
            }
            let (next, yes) = (fields.text("next").map_err(of)?, fields.text("yes").map_err(of)?);
            let no = fields.text("no").map_err(of)?;
            if shape != Shape::Decision && (yes.is_some() || no.is_some()) {
                return Err(of(Fault::new("field", "yes・no は decision に使う")));
            }
            let labels = fields.array("labels").map_err(of)?;
            let column = fields.number("column").map_err(of)?.unwrap_or(0.) as usize;
            fields.finish().map_err(of)?;
            let made = &mut flow.steps[at];
            (made.text, made.column) = (text, column);
            if let Some(labels) = labels {
                match labels.iter().map(Value::as_str).collect::<Vec<_>>().as_slice() {
                    [Some(yes), Some(no)] => made.labels = [(*yes).into(), (*no).into()],
                    _ => return Err(of(Fault::new("field", "labels は文字2つ"))),
                }
                for label in made.labels.clone() {
                    self.formulas(change, &label).map_err(of)?;
                }
            }
            targets.push((yes.or(next), no));
        }
        for (at, (next, no)) in targets.into_iter().enumerate() {
            let find = |name: String| {
                let id = names.get(&name).copied();
                id.map(Next::To).ok_or_else(|| Fault::new("field", "steps にない id").of(name))
            };
            if let Some(next) = next {
                flow.steps[at].next = find(next)?;
            }
            if let Some(no) = no {
                flow.steps[at].other = find(no)?;
            }
        }
        if let Some((at, trouble)) = flow.troubles().into_iter().next() {
            let hint = format!("steps の {} 番目：{}", at + 1, trouble.message());
            return Err(Fault::new("flow", hint));
        }
        if flow.steps.is_empty() {
            return Err(Fault::new("field", "steps が空"));
        }
        // 字下げは、図の決まりに合わせる。書いて読み直せることも、ここで確かめる。
        let mut deepest = 0;
        for step in &mut flow.steps {
            step.column = step.column.min(deepest);
            deepest = step.column + 1;
        }
        let written = flow::write(&flow, flow::Style::default(), "", "\n");
        let again = flow::read(&written).map_err(|_| Fault::new("flow", "この形は図にできない"))?;
        if again.flow.steps.len() != flow.steps.len() {
            return Err(Fault::new("flow", "この形は図にできない"));
        }
        Ok(flow)
    }

    /// 図の中の `$…$` を検査する。ほかの字は `flow` が逃がす。
    fn formulas(&self, change: &mut Change, text: &str) -> Result<(), Fault> {
        for (number, part) in text.split('$').enumerate() {
            if number % 2 == 1 && part.contains('\\') {
                change.take(gate::formula(self.desk, part)?);
            }
        }
        Ok(())
    }
}

/// 名前の合うラベルと参照を変える編集。
fn renamed(index: &Index, old: &str, new: &str) -> Vec<Edit> {
    let all = index.labels.iter().chain(&index.references);
    all.filter(|named| named.name == old)
        .map(|named| Edit::new(named.name_span.clone(), new))
        .collect()
}

fn line_range(written: &str) -> Result<std::ops::RangeInclusive<usize>, Fault> {
    let (from, to) = written.split_once('-').unwrap_or((written, written));
    match (from.trim().parse::<usize>(), to.trim().parse::<usize>()) {
        (Ok(from), Ok(to)) if 1 <= from && from <= to => Ok(from..=to),
        _ => Err(Fault::new("field", "lines は \"3-20\" の形")),
    }
}

/// `{…}` の中の「,」では切らない。
fn split_options(text: &str) -> Vec<String> {
    let mut parts = vec![String::new()];
    let mut depth = 0;
    for c in text.chars() {
        match c {
            '{' => depth += 1,
            '}' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(String::new());
                continue;
            }
            _ => {}
        }
        if let Some(last) = parts.last_mut() {
            last.push(c);
        }
    }
    parts.into_iter().map(|part| part.trim().to_owned()).filter(|part| !part.is_empty()).collect()
}

/// フローチャートの手順を、`flow` に渡せる形で返す。手で変えた図なら `None`。
pub fn steps_of(source: &str) -> Option<Value> {
    let start = source.find(flow::MARK)?;
    let end = source.find("\\end{tikzpicture}")? + "\\end{tikzpicture}".len();
    let found = flow::read(&source.get(start..end)?.replace("\r\n", "\n")).ok()?;
    let flow = found.flow;
    let name = |at: usize| format!("s{}", at + 1);
    let named: Vec<usize> = flow
        .arrows()
        .into_iter()
        .filter(|arrow| arrow.branch == Some(1) || flow.follow(arrow.from) != Some(arrow.to))
        .map(|arrow| arrow.to)
        .collect();
    let steps = flow.steps.iter().enumerate().map(|(at, step)| {
        let mut made = Map::new();
        if named.contains(&at) {
            made.insert("id".into(), name(at).into());
        }
        let shape = match step.shape {
            Shape::Process => None,
            Shape::Decision => Some("decision"),
            Shape::Terminal | Shape::Connector => Some("terminal"),
            Shape::Data => Some("data"),
            Shape::Routine => Some("routine"),
        };
        if let Some(shape) = shape {
            made.insert("shape".into(), shape.into());
        }
        made.insert("text".into(), step.text.clone().into());
        if let Some(to) = flow.target(at, 0).filter(|to| flow.follow(at) != Some(*to)) {
            made.insert("next".into(), name(to).into());
        }
        if let Some(to) = flow.target(at, 1) {
            made.insert("no".into(), name(to).into());
            if step.labels != ["はい", "いいえ"] {
                made.insert("labels".into(), json!(step.labels));
            }
        }
        if step.column > 0 {
            made.insert("column".into(), step.column.into());
        }
        Value::Object(made)
    });
    Some(steps.collect())
}
