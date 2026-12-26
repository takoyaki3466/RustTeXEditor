//! エージェントから来たものの検査。本文に書ける TeX を文中のものに限り、増えた問題を見つける。

use std::collections::{BTreeMap, BTreeSet};

use crate::desk::Desk;
use crate::diagnostics::Diagnostic;
use crate::document::{Document, Edit};
use crate::index::{Index, Span};
use crate::lexer::Kind;
use crate::project::{self, is_image};
use crate::punctuation::{self, Place};
use crate::rules::Severity;
use crate::symbols;
use crate::words::COMMANDS;

/// 止めた理由。エージェントが次の1手を決められるだけの短さにする。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Fault {
    /// 何番目の操作か（0 から）。
    pub i: Option<usize>,
    pub code: String,
    pub id: Option<String>,
    pub hint: String,
}

impl Fault {
    pub fn new(code: impl Into<String>, hint: impl Into<String>) -> Self {
        Self { code: code.into(), hint: hint.into(), ..Self::default() }
    }

    pub fn of(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }
}

/// 検査を通した文字。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Cleaned {
    pub text: String,
    /// 使っている命令に要るパッケージ。
    pub packages: BTreeSet<String>,
    /// どこにも定義の見つからない命令。
    pub unknown: BTreeSet<String>,
}

/// 文書の作りや、TeX の読み方を変える命令。
const FORBIDDEN: &[&str] = &[
    "catcode",
    "write",
    "immediate",
    "directlua",
    "latelua",
    "luaexec",
    "luadirect",
    "input",
    "include",
    "includeonly",
    "subfile",
    "InputIfFileExists",
    "openin",
    "openout",
    "read",
    "closein",
    "closeout",
    "special",
    "csname",
    "endcsname",
    "expandafter",
    "noexpand",
    "def",
    "gdef",
    "edef",
    "xdef",
    "let",
    "futurelet",
    "global",
    "long",
    "outer",
    "chardef",
    "mathchardef",
    "countdef",
    "dimendef",
    "skipdef",
    "toksdef",
    "newcount",
    "newdimen",
    "newif",
    "newcommand",
    "renewcommand",
    "providecommand",
    "DeclareRobustCommand",
    "newenvironment",
    "renewenvironment",
    "NewDocumentCommand",
    "RenewDocumentCommand",
    "DeclareMathOperator",
    "newtheorem",
    "usepackage",
    "RequirePackage",
    "documentclass",
    "usetikzlibrary",
    "makeatletter",
    "makeatother",
    "scantokens",
    "endlinechar",
    "escapechar",
    "aftergroup",
    "afterassignment",
    "output",
    "shipout",
    "everypar",
    "AtBeginDocument",
    "AtEndDocument",
    "AddToHook",
    "ExplSyntaxOn",
    "ShellEscape",
    "pdfximage",
    "pdfextension",
    "stop",
    "endinput",
    "batchmode",
    "nonstopmode",
    "else",
    "fi",
    "loop",
    "repeat",
    "setlength",
    "addtolength",
    "setcounter",
    "addtocounter",
    "captionsetup",
    "lstset",
    "setminted",
    "hypersetup",
    "graphicspath",
    "patchcmd",
    "font",
    "uppercase",
    "lowercase",
    "char",
    "endgroup",
    "begingroup",
    "bgroup",
    "egroup",
    "bibliography",
    "addbibresource",
    "printbibliography",
    "pagestyle",
    "openup",
    "advance",
    "multiply",
    "divide",
    "the",
    "string",
    "meaning",
    "jobname",
    "number",
    "romannumeral",
    "obeylines",
    "obeyspaces",
    "makeatother",
    "usepgflibrary",
    "typeout",
    "message",
    "errmessage",
    "show",
    "tracingall",
    "eTeX",
    "unexpanded",
    "detokenize",
];

/// 専用の操作があるもの。
const INSTEAD: &[(&str, &str)] = &[
    ("label", "label の項目"),
    ("caption", "fig・table・code の caption"),
    ("captionof", "fig・table・code の caption"),
    ("includegraphics", "fig"),
    ("lstinputlisting", "code"),
    ("inputminted", "code"),
    ("verbatiminput", "code"),
    ("bibitem", "bib"),
    ("item", "list"),
    ("par", "空行（段落を分ける）"),
    ("tikz", "flow"),
];

const FORMULAS: &[&str] = &[
    "aligned",
    "alignedat",
    "gathered",
    "split",
    "cases",
    "dcases",
    "matrix",
    "pmatrix",
    "bmatrix",
    "Bmatrix",
    "vmatrix",
    "Vmatrix",
    "smallmatrix",
    "array",
    "subarray",
];

fn instead_of_environment(name: &str) -> &'static str {
    match name.trim_end_matches('*') {
        "figure" => "fig",
        "table" | "tabular" | "tabularx" | "longtable" => "table",
        "itemize" | "enumerate" | "description" => "list",
        "lstlisting" | "minted" | "verbatim" => "code",
        "tikzpicture" => "flow",
        "thebibliography" => "bib",
        name if crate::index::is_math(name) || name == "eqnarray" => "math",
        _ => "",
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Inside {
    Text,
    /// 名前や URL など、書いたとおりに渡すもの。
    Kept,
}

/// 特別な字を逃がした本文。数式と、文字ではない引数の中はそのままにする。
fn escape(desk: &Desk, input: &str) -> Result<String, Fault> {
    let known = &desk.project.syntax().text_arguments;
    let mut out = String::with_capacity(input.len() + 16);
    let mut inside = vec![Inside::Text];
    // 引数を待っている命令と、次の引数の番号。
    let mut command: Option<(&str, usize)> = None;
    let mut math: Option<&str> = None;
    let mut rest = input;
    while let Some(c) = rest.chars().next() {
        let here = *inside.last().unwrap_or(&Inside::Text);
        let next = &rest[c.len_utf8()..];
        if rest.starts_with("^^") {
            return Err(Fault::new("tex", "「^^」は使えない"));
        }
        if c == '\\' {
            let length = next.bytes().take_while(u8::is_ascii_alphabetic).count();
            if length == 0 {
                let symbol = next
                    .chars()
                    .next()
                    .ok_or_else(|| Fault::new("tex", "終わりの「\\」は書けない"))?;
                match symbol {
                    '[' | ']' => return Err(Fault::new("use", "別の行の数式は math を使う")),
                    '(' => math = Some("\\)"),
                    ')' => math = None,
                    _ => {}
                }
                let end = 1 + symbol.len_utf8();
                out.push_str(&rest[..end]);
                rest = &rest[end..];
                command = None;
                continue;
            }
            let name = &next[..length];
            let mut end = 1 + length;
            if name == "verb" || name == "lstinline" {
                let star = usize::from(rest[end..].starts_with('*'));
                let open = rest[end + star..].chars().next();
                let close = open.map(|open| if open == '{' { '}' } else { open });
                let body = open.map_or(0, char::len_utf8) + end + star;
                let found = close.and_then(|close| Some((close, rest[body..].find(close)?)));
                let (close, at) =
                    found.ok_or_else(|| Fault::new("brace", "\\verb が閉じていない"))?;
                end = body + at + close.len_utf8();
            } else {
                command = Some((name, 1));
            }
            out.push_str(&rest[..end]);
            rest = &rest[end..];
            continue;
        }
        rest = next;
        match c {
            '{' => {
                inside.push(match command {
                    _ if here == Inside::Kept => Inside::Kept,
                    Some((name, number)) => {
                        let text = known.get(name).is_some_and(|list| list.contains(&number));
                        if text { Inside::Text } else { Inside::Kept }
                    }
                    None => Inside::Text,
                });
                // 引数の番号は、閉じたときに進める。
                out.push(c);
                if let Some((_, number)) = &mut command {
                    *number += 1;
                }
                if inside.last() == Some(&Inside::Kept) {
                    // 中を、対になる括弧まで写す。
                    let mut depth = 1;
                    let mut end = rest.len();
                    for (at, c) in rest.char_indices() {
                        match c {
                            '{' => depth += 1,
                            '}' => depth -= 1,
                            _ => {}
                        }
                        if depth == 0 {
                            end = at;
                            break;
                        }
                    }
                    if rest[..end].contains("^^") {
                        return Err(Fault::new("tex", "「^^」は使えない"));
                    }
                    out.push_str(&rest[..end]);
                    rest = &rest[end..];
                } else {
                    command = None;
                }
                continue;
            }
            '}' => {
                if inside.len() > 1 {
                    inside.pop();
                }
                out.push(c);
                if !rest.starts_with(['{', '[']) {
                    command = None;
                }
                continue;
            }
            '[' if command.is_some() => {
                let end = rest.find(']').map_or(rest.len(), |at| at + 1);
                out.push(c);
                out.push_str(&rest[..end]);
                rest = &rest[end..];
                continue;
            }
            '*' if command.is_some() => {
                out.push(c);
                continue;
            }
            '$' => {
                if rest.starts_with('$') {
                    return Err(Fault::new("use", "別の行の数式は math を使う"));
                }
                math = if math == Some("$") { None } else { Some("$") };
                out.push(c);
            }
            '%' => out.push_str("\\%"),
            '#' => out.push_str("\\#"),
            '&' | '_' if math.is_none() => {
                out.push('\\');
                out.push(c);
            }
            '^' if math.is_none() => {
                return Err(Fault::new("tex", "「^」は $…$ の中に書く"));
            }
            '\r' => {}
            c => out.push(c),
        }
        command = None;
    }
    Ok(out)
}

/// 使ってよい命令だけか。要るパッケージと、知らない命令も集める。
fn commands(desk: &Desk, text: &str, index: &Index, found: &mut Cleaned) -> Result<(), Fault> {
    let project = &desk.project;
    let syntax = project.syntax();
    let mut defined: Option<BTreeSet<String>> = None;
    for (number, token) in index.tokens.iter().enumerate() {
        if token.kind != Kind::Command {
            continue;
        }
        let name = &text[token.start + 1..token.end];
        if name == "begin" || name == "end" {
            let open = index.tokens.get(number + 1).map_or(token.end, |open| open.end);
            let end = text[open..].find('}').map_or(text.len(), |at| open + at);
            let inner = text[open..end].trim();
            if FORMULAS.contains(&inner) {
                if inner != "array" {
                    found.packages.insert("amsmath".into());
                }
                continue;
            }
            let hint = match instead_of_environment(inner) {
                "" => format!("環境「{inner}」は本文に書けない"),
                other => format!("「{inner}」は {other} を使う"),
            };
            return Err(Fault::new("use", hint));
        }
        if syntax.headings.contains_key(name) {
            return Err(Fault::new("use", format!("\\{name} は head を使う")));
        }
        if let Some((_, other)) = INSTEAD.iter().find(|(known, _)| *known == name) {
            return Err(Fault::new("use", format!("\\{name} の代わりに {other} を使う")));
        }
        let conditional = name.starts_with("if") && name != "iff";
        if FORBIDDEN.contains(&name) || conditional || name.starts_with("pgf") {
            return Err(Fault::new("tex", format!("\\{name} は使えない")));
        }
        let word = COMMANDS.iter().find(|word| word.name == name).map(|word| word.package);
        let symbol = symbols::find(name).map(|symbol| symbol.package);
        found.packages.extend(
            word.into_iter().chain(symbol).filter(|name| !name.is_empty()).map(str::to_owned),
        );
        if word.is_some()
            || symbol.is_some()
            || syntax.text_arguments.contains_key(name)
            || syntax.references.iter().any(|known| known == name)
            || BASIC.contains(&name)
        {
            continue;
        }
        let defined = defined.get_or_insert_with(|| definitions(desk));
        if !defined.contains(name) {
            found.unknown.insert(name.to_owned());
        }
    }
    Ok(())
}

/// 辞書にないが、どの文書でも使えるもの。
const BASIC: &[&str] = &[
    "right",
    "big",
    "Big",
    "bigg",
    "Bigg",
    "bigl",
    "bigr",
    "Bigl",
    "Bigr",
    "middle",
    "mathsf",
    "mathtt",
    "mathop",
    "mathrel",
    "mathbin",
    "textstyle",
    "scriptstyle",
    "hfill",
    "bfseries",
    "itshape",
    "ttfamily",
    "textnormal",
    "textsc",
    "textup",
    "textmd",
    "footnotemark",
    "footnotetext",
    "nolinebreak",
    "linebreak",
    "newline",
    "mbox",
    "fbox",
    "hbox",
    "ldots",
    "dots",
    "textbackslash",
    "textasciitilde",
    "textasciicircum",
    "textbar",
    "textless",
    "textgreater",
    "textquotedblleft",
    "textquotedblright",
    "copyright",
    "S",
    "P",
    "dag",
    "ddag",
    "pounds",
    "ss",
    "ae",
    "AE",
    "o",
    "O",
    "aa",
    "AA",
    "l",
    "L",
    "i",
    "j",
    "nocite",
    "pageref",
    "phantom",
    "hphantom",
    "vphantom",
    "stackrel",
    "frac",
    "over",
    "prime",
    "nolinkurl",
    "relax",
    "enspace",
    "thinspace",
    "indent",
    "cdots",
    "vdots",
    "ddots",
    "mathstrut",
    "strut",
    "lstinline",
];

fn definitions(desk: &Desk) -> BTreeSet<String> {
    let indexes = desk.project.files.keys().filter_map(|path| desk.project.index(path));
    indexes.flat_map(|i| i.definitions.iter().map(|d| d.name.clone()).collect::<Vec<_>>()).collect()
}

fn parse(desk: &Desk, text: &str) -> (Document, Index) {
    let document = Document::from_text(text);
    let index = Index::build(&document, desk.project.syntax());
    (document, index)
}

/// 本文に入れる文字。逃がす字と句読点は直し、文書の形を変えるものは断る。
/// `line` なら、改行を空白にして1行にする。
pub fn prose(desk: &Desk, input: &str, line: bool) -> Result<Cleaned, Fault> {
    let input = input.trim().replace("\r\n", "\n");
    let input = if line { input.replace('\n', " ") } else { input };
    let mut found = Cleaned { text: escape(desk, &input)?, ..Cleaned::default() };
    let (mut document, index) = parse(desk, &found.text);
    if !index.problems.is_empty() {
        return Err(Fault::new("brace", "括弧か数式が閉じていない"));
    }
    commands(desk, &found.text.clone(), &index, &mut found)?;
    if let Some(style) = desk.punctuation() {
        let whole = 0..found.text.len();
        let survey = punctuation::survey(&found.text, &index, desk.project.syntax(), whole);
        let places = [Place::Body, Place::Heading, Place::Caption, Place::Argument];
        let edits = punctuation::edits(&found.text, &survey, &places, style);
        if document.apply(edits, "").is_ok() {
            found.text = document.text().to_owned();
        }
    }
    Ok(found)
}

/// 数式の中身。`$` や環境で囲まずに渡してもらう。
pub fn formula(desk: &Desk, input: &str) -> Result<Cleaned, Fault> {
    let input = input.trim().replace("\r\n", "\n");
    if input.contains("^^") {
        return Err(Fault::new("tex", "「^^」は使えない"));
    }
    if input.is_empty() || input.contains("\n\n") {
        return Err(Fault::new("tex", "数式が空か、空行を含む"));
    }
    let mut found = Cleaned { text: input, ..Cleaned::default() };
    let (_, index) = parse(desk, &found.text);
    if !index.problems.is_empty() {
        return Err(Fault::new("brace", "括弧が閉じていない"));
    }
    let bad = |token: &crate::index::Token| {
        matches!(token.kind, Kind::DoubleDollar | Kind::Comment | Kind::Paragraph)
            || matches!(&found.text[token.span()], "\\[" | "\\]" | "\\(" | "\\)")
    };
    // `\text{…$x$…}` の中の `$` だけは書ける。
    let bare = index
        .tokens
        .iter()
        .any(|token| token.kind == Kind::Dollar && !found.text[..token.start].contains("\\text"));
    if bare || index.tokens.iter().any(bad) {
        return Err(Fault::new("tex", "$・\\[・% を付けずに、式だけを渡す"));
    }
    commands(desk, &found.text.clone(), &index, &mut found)?;
    Ok(found)
}

/// 要素の中のコードに、そのまま書く文字。
pub fn raw(text: &str, environment: &str) -> Result<String, Fault> {
    if text.contains(&format!("\\end{{{environment}}}")) {
        return Err(Fault::new("tex", "コードの中に、環境の終わりと同じ文字は書けない"));
    }
    Ok(text.replace("\r\n", "\n"))
}

pub fn label(desk: &Desk, name: &str) -> Result<String, Fault> {
    let bad = |c: char| c.is_whitespace() || c.is_control() || "{}\\%#,~$&^@\"".contains(c);
    if name.is_empty() || name.contains(bad) {
        return Err(Fault::new("label", "ラベルに使えない文字がある").of(name));
    }
    if desk.labels().iter().any(|known| known == name) {
        return Err(Fault::new("label", "このラベルはもうある").of(name));
    }
    Ok(name.to_owned())
}

/// 文書フォルダの中のファイルだけを通す。リンクの先と `.` で始まるフォルダは、もともと一覧に入らない。
pub fn file(desk: &Desk, name: &str, image: bool) -> Result<String, Fault> {
    let project = &desk.project;
    let path = project::join("", name)
        .filter(|path| !path.is_empty())
        .ok_or_else(|| Fault::new("outside", "文書フォルダの外は指せない").of(name))?;
    let same = |known: &&String| known.eq_ignore_ascii_case(&path);
    let assets = project.assets.iter().map(|asset| &asset.path);
    let found = assets.chain(project.files.keys()).find(same);
    let found = found.ok_or_else(|| Fault::new("missing", "ファイルがない").of(name))?;
    if image && !is_image(std::path::Path::new(found)) {
        return Err(Fault::new("kind", "画像のファイルではない").of(name));
    }
    if found.contains(['{', '}', '%', '#', '\\', '~', '$', '&']) {
        return Err(Fault::new("name", "ファイル名に、TeX で書けない文字がある").of(name));
    }
    Ok(found.clone())
}

/// 画像でも本文でもないファイルを読む。
pub fn read(desk: &Desk, name: &str) -> Result<String, Fault> {
    let bytes = std::fs::read(desk.project.folder.join(name))
        .map_err(|_| Fault::new("missing", "ファイルを読めない").of(name))?;
    String::from_utf8(bytes)
        .map_err(|_| Fault::new("kind", "UTF-8 のファイルだけ載せられる").of(name))
}

pub type Edits = BTreeMap<String, Vec<Edit>>;

/// 編集が、対象と決めた範囲に収まり、変更禁止の部分に触れないか。
pub fn scope(desk: &Desk, edits: &Edits, allowed: &[(String, Span)]) -> Result<(), Fault> {
    for (path, edits) in edits {
        for edit in edits {
            let inside = allowed.iter().any(|(file, span)| {
                file == path && span.start <= edit.range.start && edit.range.end <= span.end
            });
            if !inside {
                return Err(Fault::new("scope", "対象の外に触れる"));
            }
        }
    }
    desk.with_rules(|rules| rules.allows(edits))
        .map_err(|_| Fault::new("protected", "テンプレートが変更を禁じた部分"))
}

/// 反映を止める問題か。
pub fn stops(found: &Diagnostic) -> bool {
    found.severity == Severity::Error
        || matches!(found.rule.as_str(), "reference" | "citation" | "bibitem")
}

/// 前になく、後にある問題。
pub fn added<'a>(before: &[Diagnostic], after: &'a [Diagnostic]) -> Vec<&'a Diagnostic> {
    let key = |d: &Diagnostic| (d.rule.clone(), d.message.clone(), d.file.clone());
    let mut counts: BTreeMap<_, usize> = BTreeMap::new();
    for found in before {
        *counts.entry(key(found)).or_default() += 1;
    }
    after
        .iter()
        .filter(|found| found.severity != Severity::Info)
        .filter(|found| match counts.get_mut(&key(found)) {
            Some(count) if *count > 0 => {
                *count -= 1;
                false
            }
            _ => true,
        })
        .collect()
}
