//! 1ページに入らない表とコードを、ページをまたげる形に変える。
//!
//! 変えた後の文書を読み直し、行の欠けや重なりがあれば加えない。

use std::ops::RangeInclusive;

use crate::code;
use crate::document::{Document, Edit};
use crate::index::{Call, Index, Span, Syntax, is_code};
use crate::rules::FONT_SIZES;
use crate::table;

/// 変えた後の編集と、要るパッケージ。
#[derive(Clone, Debug, PartialEq)]
pub struct Paged {
    pub edit: Edit,
    pub packages: Vec<&'static str>,
}

/// 2ページ目から後の題。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Repeat {
    #[default]
    None,
    Same,
    Continued,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LongTable {
    /// どのページにも出す、見出しの行の数。
    pub heads: usize,
    pub repeat: Repeat,
    /// ページの切れ目にも罫線を引く。
    pub rule: bool,
}

impl Default for LongTable {
    fn default() -> Self {
        Self { heads: 1, repeat: Repeat::None, rule: true }
    }
}

/// 図や表の環境の、中身のほかのもの。
#[derive(Default)]
struct Around {
    /// `\caption` と、その題の文字。
    caption: Option<(String, String)>,
    labels: String,
    above: bool,
    centered: bool,
    /// 文字の大きさなどの設定と注釈。1行ずつ。
    settings: Vec<String>,
}

const LOST: &str = "変えた後の中身が元と合わないため、加えません";
const SETTINGS: [&str; 5] =
    ["setlength", "renewcommand", "captionsetup", "arrayrulecolor", "addtolength"];

/// 中身（`inner`）を除いた部分を読む。知らないものがあれば、失わないように断る。
fn around(text: &str, index: &Index, float: usize, inner: &Span) -> Result<Around, &'static str> {
    let environment = &index.environments[float];
    let mut found = Around::default();
    let mut taken = vec![inner.clone()];
    let captions: Vec<_> =
        index.captions.iter().filter(|call| call.environment == Some(float)).collect();
    if captions.len() > 1 {
        return Err("題が2つ以上あるため、変えられません");
    }
    if let Some(call) = captions.first() {
        let title = call.required(0).ok_or("題を読み取れません")?;
        let title = text[title.span.clone()].to_owned();
        found.caption = Some((text[call.span.clone()].to_owned(), title));
        found.above = call.span.start < inner.start;
        taken.push(call.span.clone());
    }
    for label in index.labels.iter().filter(|label| label.environment == Some(float)) {
        // 題の中のラベルは、題と一緒に移る。
        let within = |span: &Span| span.start <= label.span.start && label.span.end <= span.end;
        if !taken.iter().any(within) {
            found.labels.push_str(&text[label.span.clone()]);
            taken.push(label.span.clone());
        }
    }
    taken.sort_by_key(|span| span.start);
    let mut rest = String::new();
    let mut at = environment.body.start;
    for span in taken {
        rest.push_str(&text[at..span.start]);
        rest.push('\n');
        at = span.end;
    }
    rest.push_str(&text[at..environment.body.end]);

    let mut rest = rest.trim();
    while !rest.is_empty() {
        if rest.starts_with('%') {
            let end = rest.find('\n').unwrap_or(rest.len());
            // 改行を消すためだけの `%` は、もう要らない。
            if rest[1..end].trim() != "" {
                found.settings.push(rest[..end].trim_end().to_owned());
            }
            rest = rest[end..].trim_start();
            continue;
        }
        const OTHER: &str = "表やコードのほかに、移せない内容があります";
        let name = rest.strip_prefix('\\').ok_or(OTHER)?;
        let name = &name[..name.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(name.len())];
        let mut end = 1 + name.len();
        if name == "centering" {
            found.centered = true;
        } else if FONT_SIZES.contains(&name) || name == "normalsize" {
            found.settings.push(format!("\\{name}"));
        } else if SETTINGS.contains(&name) {
            let mut depth = 0;
            for (offset, c) in rest[end..].char_indices() {
                match c {
                    '{' | '[' => depth += 1,
                    '}' | ']' => depth -= 1,
                    '\\' | '%' if depth == 0 => break,
                    c if depth == 0 && !c.is_whitespace() => return Err(OTHER),
                    _ => {}
                }
                if depth == 0 && matches!(c, '}' | ']') {
                    end = 1 + name.len() + offset + c.len_utf8();
                }
            }
            found.settings.push(rest[..end].to_owned());
        } else {
            return Err(OTHER);
        }
        rest = rest[end..].trim_start();
    }
    Ok(found)
}

fn applied(text: &str, edit: &Edit, syntax: &Syntax) -> (String, Index) {
    let new = format!("{}{}{}", &text[..edit.range.start], edit.text, &text[edit.range.end..]);
    let index = Index::build(&Document::from_text(&new), syntax);
    (new, index)
}

/// 環境の外側が、本文だけか。
fn is_free(index: &Index, parent: Option<usize>) -> bool {
    parent.is_none_or(|parent| index.environments[parent].name == "document")
}

/// 二段組の文書か。
pub fn two_columns(text: &str, index: &Index) -> bool {
    let class = index.class.as_ref().and_then(Call::optional);
    class.is_some_and(|options| {
        text[options.span.clone()].split(',').any(|option| option.trim() == "twocolumn")
    }) || index.packages.iter().any(|package| package.name == "multicol")
        || text.contains("\\twocolumn")
}

/// `table` の中の `tabular`（番号 `number`）を、`longtable` に変える。
pub fn long_table(
    text: &str,
    index: &Index,
    syntax: &Syntax,
    number: usize,
    options: LongTable,
    newline: &str,
) -> Result<Paged, &'static str> {
    let inner = index.environments.get(number).ok_or("表がありません")?;
    match inner.name.as_str() {
        "tabular" => {}
        "longtable" => return Err("もうページをまたげる表です"),
        _ => return Err("幅を決めた表（tabular*・tabularx など）は、変えられません"),
    }
    let float = inner.parent.ok_or("table の中の表だけを変えられます")?;
    let outer = &index.environments[float];
    match outer.name.as_str() {
        "table" => {}
        "table*" => return Err("二段組にまたがる表は、変えられません"),
        "tabular" | "tabularx" | "tabular*" | "array" => {
            return Err("表の中の表は、変えられません");
        }
        "minipage" | "sidewaystable" | "landscape" | "turn" | "rotate" => {
            return Err("箱や回転の中の表は、変えられません");
        }
        _ => return Err("table の中の表だけを変えられます"),
    }
    if !is_free(index, outer.parent) {
        return Err("ほかの環境の中にある表は、変えられません");
    }
    let place = &text[outer.span.start..outer.body.start];
    if place.contains('H') {
        return Err("位置を固定した表は、変えられません");
    }
    let table = table::read(text, index, number);
    if let Some(reason) = table.locked {
        return Err(reason);
    }
    if table.rows.len() <= options.heads {
        return Err("見出しの行の数は、表の行の数より小さくしてください");
    }
    let around = around(text, index, float, &inner.span)?;
    if around.caption.is_none() && options.repeat != Repeat::None {
        return Err("題がありません");
    }
    if around.caption.is_some() && !around.above && options.repeat != Repeat::None {
        return Err("題が下にある表では、2ページ目からの題を出せません");
    }

    let columns = inner.arguments.iter().rfind(|a| !a.optional).ok_or("列を読み取れません")?;
    let columns = &text[columns.span.clone()];
    // 見出しは、次の行の前にある罫線まで。
    let split = match options.heads {
        0 => table.body.start,
        heads => {
            let last = table.rows[heads - 1].end.clone().ok_or("見出しの行を読み取れません")?;
            let next = table.rows[heads].cells[0].span.start;
            // 空のセルでは、セルの始まりが `&` の前の空白を含む。
            last.end + text[last.end..next].trim_end().len()
        }
    };
    let head = text[table.body.start..split].trim();
    let mut rest = text[split..table.body.end].trim().to_owned();
    let title = around.caption.as_ref().map(|(call, _)| format!("{call}{}", around.labels));
    let title = title.or_else(|| (!around.labels.is_empty()).then(|| around.labels.clone()));

    let mut lines: Vec<String> = Vec::new();
    let above = title.as_ref().filter(|_| around.above || around.caption.is_none());
    lines.extend(above.map(|title| format!("{title}\\\\")));
    let repeated = around.caption.as_ref().and_then(|(_, title)| match options.repeat {
        Repeat::None => None,
        Repeat::Same => Some(format!("\\caption[]{{{title}}}\\\\")),
        Repeat::Continued => Some(format!("\\caption[]{{{title}（続き）}}\\\\")),
    });
    let headed = !head.is_empty();
    lines.extend(headed.then(|| head.to_owned()));
    if headed || repeated.is_some() {
        lines.push("\\endfirsthead".into());
        lines.extend(repeated);
        lines.extend(headed.then(|| head.to_owned()));
        lines.push("\\endhead".into());
    }
    if options.rule {
        let booktabs = text[table.body.clone()].contains("\\toprule");
        lines.push(if booktabs { "\\bottomrule" } else { "\\hline" }.into());
        lines.push("\\endfoot".into());
        lines.push("\\endlastfoot".into());
    }
    if let Some(title) = title.clone().filter(|_| above.is_none()) {
        if table.rows.last().is_some_and(|row| row.end.is_none()) {
            rest.push_str("\\\\");
        }
        lines.push(rest);
        lines.push(title);
    } else {
        lines.push(rest);
    }
    let left = if around.centered { "" } else { "[l]" };
    let body = lines.join(&format!("{newline}  "));
    let mut new = format!(
        "\\begin{{longtable}}{left}{{{columns}}}{newline}  {body}{newline}\\end{{longtable}}"
    );
    if around.caption.is_none() {
        // longtable は、題がなくても表の番号を進める。
        new.push_str(&format!("{newline}\\addtocounter{{table}}{{-1}}"));
    }
    if !around.settings.is_empty() {
        let settings = around.settings.join(newline);
        new = format!("{{{settings}{newline}{new}}}");
    }
    let edit = Edit::new(outer.span.clone(), new);

    // 読み直して比べる。
    let (after, now) = applied(text, &edit, syntax);
    let made = now
        .environments
        .iter()
        .find(|e| e.name == "longtable" && e.span.start >= edit.range.start)
        .ok_or(LOST)?;
    let part = &after[made.body.clone()];
    let past = |mark: &str| part.find(mark).map(|at| made.body.start + at + mark.len());
    let content = ["\\endlastfoot", "\\endhead"].into_iter().find_map(past);
    let above = above.map_or(0, |title| title.len() + 2);
    let lead = part.len() - part.trim_start().len();
    let start = made.body.start + if above > 0 { lead + above } else { 0 };
    let mut rows = Vec::new();
    if let Some(end) = part.find("\\endfirsthead") {
        rows = table::cells(&after, &now, start..made.body.start + end).ok_or(LOST)?;
    }
    let end = match &around.caption {
        Some((call, _)) if !around.above => after[..made.body.end].rfind(call.as_str()),
        _ => Some(made.body.end),
    };
    rows.extend(
        table::cells(&after, &now, content.unwrap_or(start)..end.ok_or(LOST)?).ok_or(LOST)?,
    );
    let old: Vec<Vec<String>> = table
        .rows
        .iter()
        .map(|row| row.cells.iter().map(|cell| cell.text.clone()).collect())
        .collect();
    let names = |index: &Index| index.labels.iter().map(|l| l.name.clone()).collect::<Vec<_>>();
    if rows != old
        || names(index) != names(&now)
        || !now.problems.is_empty() && index.problems.is_empty()
    {
        return Err(LOST);
    }
    Ok(Paged { edit, packages: vec!["longtable"] })
}

/// コードの分け方。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Paging {
    /// ページをまたいで続ける。`closed` なら、切れ目でも枠を閉じる。
    Continue { closed: bool },
    /// 1ページにまとめる。
    Together,
    /// 行の範囲ごとに分ける。元のファイルの行（写したコードでは、その中の行）で数える。
    Ranges(Vec<RangeInclusive<usize>>),
}

/// 載せているコード。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listing {
    pub span: Span,
    /// 外部のファイル。本文に写したものにはない。
    pub path: Option<String>,
    pub first: usize,
    /// 最後の行。ファイルの終わりまでなら `None`。
    pub last: Option<usize>,
    name: String,
    options: String,
    /// ファイルの名前や言語。括弧ごと。
    arguments: String,
    body: Option<Span>,
    parent: Option<usize>,
}

fn split_options(text: &str) -> Vec<&str> {
    let (mut depth, mut from) = (0, 0);
    let mut found = Vec::new();
    for (at, c) in text.char_indices() {
        match c {
            '{' | '[' => depth += 1,
            '}' | ']' => depth -= 1,
            ',' if depth == 0 => {
                found.push(text[from..at].trim());
                from = at + 1;
            }
            _ => {}
        }
    }
    found.push(text[from..].trim());
    found.retain(|option| !option.is_empty());
    found
}

fn option<'a>(options: &'a str, name: &str) -> Option<&'a str> {
    split_options(options).into_iter().find_map(|option| {
        let (key, value) = option.split_once('=')?;
        (key.trim() == name).then_some(value.trim())
    })
}

/// 文書に載せているコードを、すべて読む。
pub fn listings(text: &str, index: &Index) -> Vec<Listing> {
    let read = |name: &str, arguments: &[crate::index::Argument]| {
        let options = arguments.iter().find(|argument| argument.optional);
        let options = options.map_or("", |argument| &text[argument.span.clone()]);
        let others = arguments.iter().filter(|argument| !argument.optional);
        let others = others.map(|argument| &text[argument.outer()]).collect::<String>();
        (name.to_owned(), options.to_owned(), others)
    };
    let mut found = Vec::new();
    for call in &index.inputs {
        if !matches!(call.name.as_str(), "lstinputlisting" | "inputminted") {
            continue;
        }
        let Some(path) = call.arguments.iter().rfind(|argument| !argument.optional) else {
            continue;
        };
        let (name, options, arguments) = read(&call.name, &call.arguments);
        let line = |key| option(&options, key).and_then(|value| value.parse().ok());
        found.push(Listing {
            span: call.span.clone(),
            path: Some(text[path.span.clone()].to_owned()),
            first: line("firstline").unwrap_or(1),
            last: line("lastline"),
            name,
            options,
            arguments,
            body: None,
            parent: call.environment,
        });
    }
    for environment in index.environments.iter().filter(|e| is_code(&e.name)) {
        let body = &text[environment.body.clone()];
        let (Some(lead), Some(tail)) = (body.find('\n'), body.rfind('\n')) else { continue };
        if tail <= lead {
            continue;
        }
        let start = environment.body.start;
        let end = start + body[..tail].trim_end_matches('\r').len();
        let body = start + lead + 1..end.max(start + lead + 1);
        let (name, options, arguments) = read(&environment.name, &environment.arguments);
        found.push(Listing {
            span: environment.span.clone(),
            path: None,
            first: 1,
            last: Some(text[body.clone()].split('\n').count()),
            name,
            options,
            arguments,
            body: Some(body),
            parent: environment.parent,
        });
    }
    found.sort_by_key(|listing| listing.span.start);
    found
}

/// この場所のコード。図の中なら、その図のどこでもよい。
pub fn listing_at(text: &str, index: &Index, at: usize) -> Option<Listing> {
    let mut all = listings(text, index);
    let inside = |span: &Span| span.start <= at && at <= span.end;
    if let Some(found) = all.iter().position(|listing| inside(&listing.span)) {
        return Some(all.swap_remove(found));
    }
    all.retain(|listing| {
        listing.parent.map(|parent| &index.environments[parent]).is_some_and(|parent| {
            matches!(parent.name.as_str(), "figure" | "table") && inside(&parent.span)
        })
    });
    (all.len() == 1).then(|| all.remove(0))
}

impl Listing {
    /// 指定を変えて、この範囲だけを載せる書き方。
    fn write(
        &self,
        text: &str,
        range: Option<&RangeInclusive<usize>>,
        set: &[(&str, String)],
        newline: &str,
    ) -> String {
        let mut set = set.to_vec();
        if let Some(range) = range {
            if self.body.is_none() {
                set.push(("firstline", range.start().to_string()));
                set.push(("lastline", range.end().to_string()));
            }
            // 番号は、分ける前と同じになるように続ける。
            let base = option(&self.options, "firstnumber").and_then(|value| value.parse().ok());
            let base: usize = base.unwrap_or(self.first);
            set.push(("firstnumber", (base + range.start() - self.first).to_string()));
        }
        let mut options: Vec<String> = split_options(&self.options)
            .into_iter()
            .filter(|option| {
                let key = option.split('=').next().unwrap_or_default().trim();
                set.iter().all(|(name, _)| *name != key)
            })
            .map(str::to_owned)
            .collect();
        options.extend(set.iter().map(|(name, value)| format!("{name}={value}")));
        let options =
            if options.is_empty() { String::new() } else { format!("[{}]", options.join(",")) };
        let (name, arguments) = (&self.name, &self.arguments);
        let Some(body) = &self.body else {
            return format!("\\{name}{options}{arguments}");
        };
        let lines: Vec<&str> =
            text[body.clone()].split('\n').map(|line| line.trim_end_matches('\r')).collect();
        let lines = match range {
            Some(range) => &lines[range.start() - 1..*range.end()],
            None => &lines[..],
        };
        let lines = lines.join(newline);
        format!("\\begin{{{name}}}{options}{arguments}{newline}{lines}{newline}\\end{{{name}}}")
    }
}

/// 範囲が、最初から最後までを1回ずつ含むか。
pub fn check_ranges(
    ranges: &[RangeInclusive<usize>],
    first: usize,
    last: usize,
) -> Result<(), String> {
    if ranges.len() < 2 {
        return Err("2つ以上の範囲に分けてください".into());
    }
    let mut next = first;
    for range in ranges {
        let (from, to) = (*range.start(), *range.end());
        if from > to {
            return Err(format!("{from}-{to} は、行の順が逆です"));
        }
        if from > next {
            return Err(format!("{next} 行目が、どこにも入っていません"));
        }
        if from < next {
            return Err(format!("{from} 行目が、2回入っています"));
        }
        if to > last {
            return Err(format!("最後の行は {last} 行目です"));
        }
        next = to + 1;
    }
    if next <= last {
        Err(format!("{next} 行目が、どこにも入っていません"))
    } else {
        Ok(())
    }
}

/// コードの、ページのまたぎ方を変える。`last` は、載せている最後の行。
pub fn paginate(
    text: &str,
    index: &Index,
    syntax: &Syntax,
    listing: &Listing,
    last: usize,
    paging: &Paging,
    newline: &str,
) -> Result<Paged, String> {
    let float = listing.parent.filter(|parent| index.environments[*parent].name != "document");
    let float = match float.map(|number| (number, index.environments[number].name.as_str())) {
        None => None,
        Some((number, "figure" | "table")) => Some(number),
        Some((_, "figure*" | "table*")) => {
            return Err("二段組にまたがる図のコードは、変えられません".into());
        }
        Some(_) => return Err("ほかの環境の中にあるコードは、変えられません".into()),
    };
    if float.is_some_and(|number| !is_free(index, index.environments[number].parent)) {
        return Err("ほかの環境の中にあるコードは、変えられません".into());
    }
    let around = float.map(|number| around(text, index, number, &listing.span)).transpose()?;
    let whole = float.map_or(listing.span.clone(), |n| index.environments[n].span.clone());
    let mut packages = Vec::new();
    // 本文へ写したコードは、元のファイルの印を引き継ぐ。
    let copied = listing.body.as_ref().and_then(|body| {
        code::copies(text, index).into_iter().find(|copied| copied.body.start == body.start)
    });
    if copied.is_some() && float.is_some() && !matches!(paging, Paging::Together) {
        return Err("図の中へ写したコードは、ソースで分けてください".into());
    }

    let (range, new) = match paging {
        Paging::Continue { closed } => {
            if !closed && float.is_none() {
                return Err("このコードは、もうページをまたいで続きます".into());
            }
            let code = if *closed {
                packages.push("framed");
                let code = listing.write(text, None, &[("frame", "none".into())], newline);
                format!("\\begin{{framed}}{newline}{code}{newline}\\end{{framed}}")
            } else {
                text[listing.span.clone()].to_owned()
            };
            let mut new = code;
            if let (Some(around), Some(float)) = (&around, float) {
                if let Some((call, _)) = &around.caption {
                    // 図の外でも、図の番号と題を保つ。
                    let kind = &index.environments[float].name;
                    let rest = call.strip_prefix("\\caption").ok_or("題を読み取れません")?;
                    let title = format!("\\captionof{{{kind}}}{rest}{}", around.labels);
                    new = if around.above {
                        format!("{title}{newline}{new}")
                    } else {
                        format!("{new}{newline}{title}")
                    };
                    packages.push("caption");
                }
                if !around.settings.is_empty() {
                    new = format!("{{{}{newline}{new}}}", around.settings.join(newline));
                }
            }
            (whole, new)
        }
        Paging::Together => {
            if float.is_some() {
                return Err("図の中のコードは、もう1ページにまとまっています".into());
            }
            let code = &text[listing.span.clone()];
            let new = format!(
                "\\par\\noindent\\begin{{minipage}}{{\\linewidth}}{newline}{code}{newline}\\end{{minipage}}\\par"
            );
            (whole, new)
        }
        Paging::Ranges(ranges) => {
            check_ranges(ranges, listing.first, last)?;
            let mut parts = Vec::new();
            let mut start = whole.start;
            for (number, range) in ranges.iter().enumerate() {
                let code = listing.write(text, Some(range), &[], newline);
                if let Some(copied) = &copied {
                    let base = copied.lines.as_ref().map_or(1, |lines| *lines.start());
                    let (from, to) = (base + range.start() - 1, base + range.end() - 1);
                    let mark = code::mark(&copied.path, &Some(from..=to));
                    let before = &text[..listing.span.start].trim_end();
                    start = before.rfind('\n').map_or(0, |at| at + 1);
                    parts.push(format!("{mark}{newline}{code}"));
                    continue;
                }
                let (Some(around), Some(float)) = (&around, float) else {
                    parts.push(code);
                    continue;
                };
                let outer = &index.environments[float];
                let mut lines = vec![text[outer.span.start..outer.body.start].to_owned()];
                lines.extend(around.centered.then(|| "  \\centering".to_owned()));
                lines.extend(around.settings.iter().map(|setting| format!("  {setting}")));
                let title = around.caption.as_ref().map(|(call, title)| match number {
                    0 => format!("  {call}{}", around.labels),
                    // 2つ目からは、同じ番号のまま続きとして出す。
                    _ => format!(
                        "  \\addtocounter{{{}}}{{-1}}{newline}  \\caption{{{title}（続き）}}",
                        outer.name
                    ),
                });
                let code = format!("  {code}");
                let (first, second) =
                    if around.above { (title, Some(code)) } else { (Some(code), title) };
                lines.extend(first);
                lines.extend(second);
                lines.push(format!("\\end{{{}}}", outer.name));
                parts.push(lines.join(newline));
            }
            (start..whole.end, parts.join(&format!("{newline}{newline}")))
        }
    };
    let edit = Edit::new(range, new);

    // 読み直して、行の欠けと重なりを調べる。
    let (after, now) = applied(text, &edit, syntax);
    let within = edit.range.start..edit.range.start + edit.text.len();
    let made: Vec<Listing> = listings(&after, &now)
        .into_iter()
        .filter(|l| within.start <= l.span.start && l.span.end <= within.end)
        .collect();
    let good = match &listing.body {
        Some(body) => {
            let lines = |text: &str, body: &Span| {
                let lines = text[body.clone()].split('\n');
                lines.map(|line| line.trim_end_matches('\r').to_owned()).collect::<Vec<_>>()
            };
            let all: Vec<String> = made
                .iter()
                .filter_map(|l| Some(lines(&after, l.body.as_ref()?)))
                .flatten()
                .collect();
            all == lines(text, body)
        }
        None => {
            let mut next = listing.first;
            made.iter().all(|part| {
                let good = part.first == next && part.path == listing.path;
                next = part.last.unwrap_or(last) + 1;
                good
            }) && next == last + 1
        }
    };
    if !good {
        return Err(LOST.into());
    }
    Ok(Paged { edit, packages })
}

#[cfg(test)]
mod tests {
    use super::*;

    const TABLE: &str = "前。\n\\begin{table}[htbp]\n  \\centering\n  \\small\n  \\caption{結果}\\label{t}\n  \\begin{tabular}{|l|r|}\n    \\hline\n    名 & 値 \\\\ \\hline\n    a & 1 \\\\\n    b &  \\\\\n    \\hline\n  \\end{tabular}\n\\end{table}\n後。\n";

    fn index(text: &str) -> Index {
        Index::build(&Document::from_text(text), &Syntax::default())
    }

    fn long(text: &str, options: LongTable) -> Result<String, &'static str> {
        let index = index(text);
        let number = index.environments.iter().rposition(|e| e.name.starts_with("tabular"));
        let syntax = Syntax::default();
        let made = long_table(text, &index, &syntax, number.unwrap(), options, "\n")?;
        Ok(applied(text, &made.edit, &syntax).0)
    }

    #[test]
    fn long_tables_keep_every_cell() {
        let all = LongTable { heads: 1, repeat: Repeat::Continued, rule: true };
        assert_eq!(
            long(TABLE, all).unwrap(),
            "前。\n{\\small\n\\begin{longtable}{|l|r|}\n  \\caption{結果}\\label{t}\\\\\n  \\hline\n    名 & 値 \\\\ \\hline\n  \\endfirsthead\n  \\caption[]{結果（続き）}\\\\\n  \\hline\n    名 & 値 \\\\ \\hline\n  \\endhead\n  \\hline\n  \\endfoot\n  \\endlastfoot\n  a & 1 \\\\\n    b &  \\\\\n    \\hline\n\\end{longtable}}\n後。\n"
        );
        let plain = LongTable { heads: 0, repeat: Repeat::None, rule: false };
        let made = long(TABLE, plain).unwrap();
        assert!(!made.contains("\\endhead"), "{made}");
        assert_eq!(long(TABLE, LongTable { heads: 3, ..all }).ok(), None);
    }

    #[test]
    fn uncertain_tables_are_refused() {
        let refused = |from: &str, to: &str| {
            let text = TABLE.replace(from, to);
            assert_ne!(text, TABLE);
            long(&text, LongTable::default()).unwrap_err()
        };
        refused("[htbp]", "[H]");
        refused("{table}", "{table*}");
        refused("{table}", "{minipage}");
        refused("{tabular}", "{tabularx}");
        refused("  \\small\n", "  説明の文\n");
        refused("  \\small\n", "  \\includegraphics{a}\n");
    }

    #[test]
    fn captions_below_stay_below() {
        let text = "\\begin{table}\n\\begin{tabular}{ll}\na & b\\\\\nc & d\n\\end{tabular}\n\\caption{x}\\label{t}\n\\end{table}\n";
        let made = long(text, LongTable::default()).unwrap();
        assert!(made.contains("c & d\\\\\n  \\caption{x}\\label{t}\n\\end{longtable}"), "{made}");
        assert!(made.starts_with("\\begin{longtable}[l]"), "{made}");
        let same = LongTable { repeat: Repeat::Same, ..LongTable::default() };
        assert!(long(text, same).is_err());
    }

    fn code(text: &str, last: usize, paging: &Paging) -> Result<String, String> {
        let index = index(text);
        let listing = listings(text, &index).remove(0);
        let syntax = Syntax::default();
        let made = paginate(text, &index, &syntax, &listing, last, paging, "\n")?;
        Ok(applied(text, &made.edit, &syntax).0)
    }

    const FILE: &str = "\\lstinputlisting[language=C,firstline=3,firstnumber=3]{a.c}\n";

    #[test]
    fn ranges_cover_every_line_once() {
        let ranges = Paging::Ranges(vec![3..=10, 11..=20]);
        assert_eq!(
            code(FILE, 20, &ranges).unwrap(),
            "\\lstinputlisting[language=C,firstline=3,lastline=10,firstnumber=3]{a.c}\n\n\\lstinputlisting[language=C,firstline=11,lastline=20,firstnumber=11]{a.c}\n"
        );
        for (ranges, part) in [
            (vec![3..=10, 12..=20], "11 行目が、どこにも"),
            (vec![3..=10, 10..=20], "10 行目が、2回"),
            (vec![3..=10, 11..=19], "20 行目が、どこにも"),
            (vec![3..=10, 11..=21], "最後の行は 20"),
        ] {
            let error = code(FILE, 20, &Paging::Ranges(ranges)).unwrap_err();
            assert!(error.contains(part), "{error}");
        }
        assert!(code(FILE, 20, &Paging::Ranges(Vec::new())).is_err());
    }

    #[test]
    fn code_in_the_text_is_split_with_its_mark() {
        let text = "% コード：a.py 5-8\n\\begin{lstlisting}[language=Python]\na\n\n  c\nd\n\\end{lstlisting}\n";
        let made = code(text, 4, &Paging::Ranges(vec![1..=2, 3..=4])).unwrap();
        assert_eq!(
            made,
            "% コード：a.py 5-6\n\\begin{lstlisting}[language=Python,firstnumber=1]\na\n\n\\end{lstlisting}\n\n% コード：a.py 7-8\n\\begin{lstlisting}[language=Python,firstnumber=3]\n  c\nd\n\\end{lstlisting}\n"
        );
    }

    #[test]
    fn code_in_a_figure_keeps_its_number() {
        let text = format!(
            "\\begin{{figure}}[htbp]\n  {FILE}  \\caption{{x}}\\label{{f}}\n\\end{{figure}}\n"
        );
        let made = code(&text, 9, &Paging::Continue { closed: false }).unwrap();
        assert_eq!(made, format!("{FILE}\\captionof{{figure}}{{x}}\\label{{f}}\n"));
        let made = code(&text, 9, &Paging::Ranges(vec![3..=5, 6..=9])).unwrap();
        assert_eq!(made.matches("\\begin{figure}[htbp]").count(), 2);
        assert_eq!(made.matches("\\label{f}").count(), 1);
        assert!(made.contains("\\addtocounter{figure}{-1}\n  \\caption{x（続き）}"), "{made}");
        assert!(code(&text, 9, &Paging::Together).is_err());
        assert!(code(FILE, 9, &Paging::Continue { closed: false }).is_err());
        assert!(code(FILE, 9, &Paging::Continue { closed: true }).unwrap().contains("frame=none"));
        assert!(code(FILE, 9, &Paging::Together).unwrap().contains("minipage"));
    }
}
