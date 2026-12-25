//! 本文の検索と置換。正規表現も使える。変更禁止の部分は置き換えない。

use std::collections::BTreeMap;
use std::ops::Range;

use regex::{Captures, Regex, RegexBuilder};

use crate::document::Edit;
use crate::fixes::{Context, protected};
use crate::index::Span;
use crate::project::{Project, RelationKind, is_bibliography};

/// 探す文字と、探し方。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Query {
    pub text: String,
    /// 大文字と小文字を区別する。
    pub case: bool,
    pub regex: bool,
}

/// 探す準備のできたもの。
#[derive(Clone, Debug)]
pub struct Pattern {
    regex: Regex,
    /// 置き換える文字の `$1` などを、取り出した部分に直す。
    expands: bool,
}

/// 探す範囲。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scope {
    File(String),
    /// ファイルの中の、選んだ部分。
    Part(String, Span),
    Whole,
}

/// まとめて置き換える編集。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plan {
    pub edits: BTreeMap<String, Vec<Edit>>,
    pub count: usize,
    /// 変更禁止の部分にあるため、置き換えなかった数。
    pub kept: usize,
}

impl Pattern {
    /// 空なら `None`。書き方の誤りは、日本語の理由を返す。
    pub fn new(query: &Query) -> Result<Option<Self>, String> {
        if query.text.is_empty() {
            return Ok(None);
        }
        let text = if query.regex { query.text.clone() } else { regex::escape(&query.text) };
        let regex = RegexBuilder::new(&text)
            .case_insensitive(!query.case)
            .multi_line(true)
            // `$` と `.` が、`\r\n` の `\r` を改行の一部として扱うように。
            .crlf(true)
            .build()
            .map_err(|error| explain(&error))?;
        Ok(Some(Self { regex, expands: query.regex }))
    }

    /// `range` に収まるもの。前後の文字は、行頭などの判定にだけ使う。
    pub fn find(&self, text: &str, range: Range<usize>) -> Vec<Span> {
        self.captures(text, range).iter().map(|found| whole(found)).collect()
    }

    fn captures<'t>(&self, text: &'t str, range: Range<usize>) -> Vec<Captures<'t>> {
        let end = text.floor_char_boundary(range.end.min(text.len()));
        let part = &text[..end];
        let mut at = text.ceil_char_boundary(range.start.min(end));
        let mut last = None;
        let mut found = Vec::new();
        while let Some(captures) = self.regex.captures_at(part, at) {
            let span = whole(&captures);
            let next = part[span.end..].chars().next().map_or(1, char::len_utf8);
            at = if span.is_empty() { span.end + next } else { span.end };
            // 前のもののすぐ後ろの空と、`\r\n` の間の空は、数えない。
            let split = span.is_empty()
                && part[..span.start].ends_with('\r')
                && part[span.start..].starts_with('\n');
            let touching = span.is_empty() && last == Some(span.start);
            if !split && !touching {
                last = Some(span.end);
                found.push(captures);
            }
            if at > end {
                break;
            }
        }
        found
    }

    /// 置き換える文字が使えるか。取り出していない番号は、書き間違いとみなす。
    pub fn check(&self, to: &str) -> Result<(), String> {
        for part in self.parts(to) {
            if let Part::Group(number) = part
                && number >= self.regex.captures_len()
            {
                return Err(format!("「${number}」に当たる「( )」がありません"));
            }
        }
        Ok(())
    }

    /// `span` にあるものを置き換えた後の文字。もう合わなければ `None`。
    pub fn replaced(&self, text: &str, span: &Span, to: &str) -> Option<String> {
        let found = self.captures(text, span.start..text.len()).into_iter().next()?;
        // 選んだ部分の終わりで切れたものは、その長さで探し直す。
        let found = if whole(&found) == *span {
            found
        } else {
            self.captures(text, span.clone())
                .into_iter()
                .next()
                .filter(|found| whole(found) == *span)?
        };
        Some(self.expand(&found, to))
    }

    fn expand(&self, found: &Captures<'_>, to: &str) -> String {
        let mut result = String::new();
        for part in self.parts(to) {
            match part {
                Part::Text(text) => result.push_str(text),
                Part::Group(number) => {
                    result.push_str(found.get(number).map_or("", |group| group.as_str()));
                }
            }
        }
        result
    }

    /// `$1`・`$0`・`$$` のほかの `$` は、数式の記号としてそのまま残す。
    fn parts<'t>(&self, to: &'t str) -> Vec<Part<'t>> {
        if !self.expands {
            return vec![Part::Text(to)];
        }
        let mut parts = Vec::new();
        let mut rest = to;
        while let Some(at) = rest.find('$') {
            let after = &rest[at + 1..];
            if let Some(after) = after.strip_prefix('$') {
                parts.push(Part::Text(&rest[..at + 1]));
                rest = after;
                continue;
            }
            let digits = after.bytes().take(2).take_while(u8::is_ascii_digit).count();
            // `$12` は、12 番がなければ `$1` と「2」。
            let length = (1..=digits)
                .rev()
                .find(|length| {
                    after[..*length].parse::<usize>().is_ok_and(|n| n < self.regex.captures_len())
                })
                .unwrap_or(digits);
            if length == 0 {
                parts.push(Part::Text(&rest[..at + 1]));
            } else {
                parts.push(Part::Text(&rest[..at]));
                parts.push(Part::Group(after[..length].parse().unwrap_or(0)));
            }
            rest = &after[length..];
        }
        parts.push(Part::Text(rest));
        parts
    }
}

enum Part<'t> {
    Text(&'t str),
    Group(usize),
}

fn whole(found: &Captures<'_>) -> Span {
    found.get(0).map_or(0..0, |all| all.range())
}

/// 正規表現の誤りを、日本語で言い直す。
fn explain(error: &regex::Error) -> String {
    let text = match error {
        regex::Error::CompiledTooBig(_) => return "正規表現が大きすぎます".into(),
        error => error.to_string(),
    };
    let known = [
        ("unclosed group", "「(」が閉じていません"),
        ("unopened group", "「)」に対応する「(」がありません"),
        ("unclosed character class", "「[」が閉じていません"),
        ("invalid character class range", "「[ ]」の中の範囲が逆です"),
        ("repetition operator missing expression", "「*」「+」「?」の前に文字がありません"),
        ("repetition quantifier expects a valid decimal", "「{ }」の中は数で書きます"),
        ("unclosed counted repetition", "「{」が閉じていません"),
        ("invalid repetition count range", "「{ }」の中の回数が逆です"),
        ("incomplete escape sequence", "終わりの「\\」の後ろに文字がありません"),
        (
            "unrecognized escape sequence",
            "「\\」の後ろの文字が使えません。「\\」は「\\\\」と書きます",
        ),
        ("look-around", "先読みと後読みは使えません"),
        ("backreferences", "「\\1」は使えません"),
        ("Unicode property not found", "「\\p{ }」の中の名前がありません"),
        ("unrecognized flag", "「(?」の後ろの文字が使えません"),
    ];
    let found = known.iter().find(|(part, _)| text.contains(part));
    found.map_or("正規表現の書き方が正しくありません", |(_, message)| message).to_owned()
}

/// 文書全体を探すときのファイル。読み込む順の TeX、スタイル、文献の順。
pub fn files(project: &Project) -> Vec<String> {
    let mut paths = project.reachable();
    if paths.is_empty() {
        paths = project.files.keys().cloned().collect();
        return paths;
    }
    let mut books: Vec<String> = Vec::new();
    for relation in paths.iter().flat_map(|path| project.relations_of(path)) {
        if let (RelationKind::Bibliography, Some(target)) = (relation.kind, relation.target)
            && is_bibliography(&target)
            && project.files.contains_key(&target)
            && !books.contains(&target)
        {
            books.push(target);
        }
    }
    paths.extend(project.styles());
    paths.extend(books);
    paths
}

/// 範囲の中の、すべての場所。
pub fn find(project: &Project, pattern: &Pattern, scope: &Scope) -> Vec<(String, Span)> {
    let mut found = Vec::new();
    for (path, range) in places(project, scope) {
        let Some(document) = project.document(&path) else { continue };
        let spans = pattern.find(document.text(), range);
        found.extend(spans.into_iter().map(|span| (path.clone(), span)));
    }
    found
}

fn places(project: &Project, scope: &Scope) -> Vec<(String, Span)> {
    match scope {
        Scope::File(path) => vec![(path.clone(), 0..usize::MAX)],
        Scope::Part(path, span) => vec![(path.clone(), span.clone())],
        Scope::Whole => files(project).into_iter().map(|path| (path, 0..usize::MAX)).collect(),
    }
}

/// 範囲の中をまとめて置き換える。
pub fn replace(
    rules: &Context<'_>,
    pattern: &Pattern,
    to: &str,
    scope: &Scope,
) -> Result<Plan, String> {
    pattern.check(to)?;
    let mut plan = Plan::default();
    for (path, range) in places(rules.project, scope) {
        let Some(document) = rules.project.document(&path) else { continue };
        let text = document.text();
        let fixed = protected(text, rules.profile, rules.facts);
        let mut edits = Vec::new();
        for found in pattern.captures(text, range) {
            let span = whole(&found);
            let new = pattern.expand(&found, to);
            if text[span.clone()] == new {
                continue;
            }
            let edit = Edit::new(span, new);
            if touches(&fixed, &edit.range) {
                plan.kept += 1;
            } else {
                edits.push(edit);
            }
        }
        plan.count += edits.len();
        if !edits.is_empty() {
            plan.edits.insert(path, edits);
        }
    }
    Ok(plan)
}

/// 変更禁止の部分に触れるか。
pub fn touches(fixed: &[Span], range: &Span) -> bool {
    fixed.iter().any(|span| {
        range.start < span.end && span.start < range.end
            || range.is_empty() && span.start < range.start && range.start < span.end
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoding::Encoding;
    use crate::project::tests::Folder;
    use crate::rules::{Facts, Profile};

    fn pattern(text: &str, case: bool, regex: bool) -> Pattern {
        Pattern::new(&Query { text: text.into(), case, regex }).unwrap().unwrap()
    }

    fn found<'t>(pattern: &Pattern, text: &'t str) -> Vec<&'t str> {
        pattern.find(text, 0..text.len()).into_iter().map(|span| &text[span]).collect()
    }

    fn plan(
        project: &Project,
        profile: &Profile,
        pattern: &Pattern,
        to: &str,
        scope: Scope,
    ) -> Plan {
        let rules =
            Context { project, profile, facts: &Facts::default(), original: &|_| None, area: None };
        replace(&rules, pattern, to, &scope).unwrap()
    }

    #[test]
    fn finds_plain_text() {
        assert_eq!(found(&pattern("実験", true, false), "実験の実験"), ["実験", "実験"]);
        assert_eq!(found(&pattern("a.b", true, false), "a.b axb"), ["a.b"]);
        assert_eq!(found(&pattern("abc", false, false), "Abc ABC abc").len(), 3);
        assert_eq!(found(&pattern("abc", true, false), "Abc ABC abc").len(), 1);
        assert_eq!(found(&pattern("\\section{", true, false), "\\section{目的}"), ["\\section{"]);
        assert!(Pattern::new(&Query::default()).unwrap().is_none());
    }

    #[test]
    fn regex_respects_lines_and_empty_matches() {
        let text = "ab\r\ncd\r\n";
        assert_eq!(found(&pattern("^.+$", true, true), text), ["ab", "cd"]);
        // 行末の空の一致は、`\r` の前になる。
        assert_eq!(pattern("$", true, true).find(text, 0..text.len()), [2..2, 6..6, 8..8]);
        // `\r\n` の間には何も入れない。
        assert!(!pattern("x*", true, true).find(text, 0..text.len()).contains(&(3..3)));
        assert_eq!(pattern("x*", true, true).find("目x的", 0..7), [0..0, 3..4, 7..7]);
    }

    #[test]
    fn part_does_not_reach_outside() {
        let text = "aaa bbb aaa";
        assert_eq!(pattern("a+", true, true).find(text, 1..9), [1..3, 8..9]);
        assert!(pattern("^a", true, true).find(text, 1..9).is_empty());
        // 終わりで切れたものも、置き換えられる。
        let all = pattern("a+", true, true);
        assert_eq!(all.replaced(text, &(8..9), "x"), Some("x".into()));
        assert_eq!(all.replaced(text, &(4..7), "x"), None);
    }

    #[test]
    fn replacement_keeps_math_marks() {
        let swap = pattern(r"(\w+)=(\w+)", true, true);
        let text = "a=b";
        let replaced = |to: &str| swap.replaced(text, &(0..3), to).unwrap();
        assert_eq!(replaced("$2=$1"), "b=a");
        assert_eq!(replaced("$2=$1x"), "b=ax");
        assert_eq!(replaced("$12"), "a2");
        assert_eq!(replaced("$x$"), "$x$");
        assert_eq!(replaced("$$1$"), "$1$");
        assert_eq!(replaced("[$0]"), "[a=b]");
        assert!(swap.check("$3").is_err());
        assert!(swap.check("$x$").is_ok());
        // 正規表現でなければ、書いたとおりに入る。
        assert_eq!(pattern("a", true, false).replaced("a", &(0..1), "$1"), Some("$1".into()));
    }

    #[test]
    fn mistakes_are_explained_in_japanese() {
        for text in
            ["(", ")", "[a", "*", "a{2", "a{3,2}", "a{x}", "\\", "\\q", "(?=a)", r"(a)\1", "[z-a]"]
        {
            let error = Pattern::new(&Query { text: text.into(), case: true, regex: true });
            let error = error.map(|_| ()).expect_err(text);
            assert!(!error.is_ascii(), "{text}：{error}");
            assert_ne!(error, "正規表現の書き方が正しくありません", "{text}");
        }
    }

    #[test]
    fn replaces_in_every_file_and_undoes_at_once() {
        let main = "\\documentclass{article}\\usepackage{my}\r\n\\begin{document}\r\n実験\\input{sub}\r\n\\bibliography{ref}\r\n\\end{document}\r\n";
        // 本文だけ Shift_JIS にする。
        let (sub, ..) = encoding_rs::SHIFT_JIS.encode("実験の結果と、表示ソの能力\r\n");
        let folder = Folder::new(&[
            ("main.tex", main.as_bytes()),
            ("sub.tex", &sub),
            ("my.sty", "% 実験\n".as_bytes()),
            ("ref.bib", "@book{a, title={実験}}\n".as_bytes()),
            ("other.tex", "実験\n".as_bytes()),
        ]);
        let mut project = Project::open(&folder.0.join("main.tex")).unwrap();
        let before: Vec<Vec<u8>> =
            project.files.values().map(|file| file.document.to_bytes().unwrap()).collect();
        assert_eq!(project.document("sub.tex").unwrap().encoding(), Encoding::ShiftJis);
        assert_eq!(files(&project), ["main.tex", "sub.tex", "my.sty", "ref.bib"]);
        let word = pattern("実験", true, false);
        assert_eq!(find(&project, &word, &Scope::Whole).len(), 4);
        let plan = plan(&project, &Profile::default(), &word, "試験", Scope::Whole);
        assert_eq!((plan.count, plan.kept, plan.edits.len()), (4, 0, 4));
        project.apply(plan.edits, "置換").unwrap();
        let (sub, ..) = encoding_rs::SHIFT_JIS.encode("試験の結果と、表示ソの能力\r\n");
        assert_eq!(project.document("sub.tex").unwrap().to_bytes().unwrap(), *sub);
        assert_eq!(project.document("main.tex").unwrap().text(), main.replace("実験", "試験"));
        project.undo("main.tex").unwrap();
        let after: Vec<Vec<u8>> =
            project.files.values().map(|file| file.document.to_bytes().unwrap()).collect();
        assert_eq!(before, after);
    }

    #[test]
    fn leaves_protected_parts() {
        let text = "\\documentclass{article}\n% 変更しない\n余白\n% ここまで\n\\begin{document}\n余白\n\\end{document}\n";
        let folder = Folder::new(&[("main.tex", text.as_bytes())]);
        let project = Project::open(&folder.0.join("main.tex")).unwrap();
        let rule = "[[rule]]\nid = \"a\"\naction = \"protect_region\"\nfrom = \"変更しない\"\nto = \"ここまで\"\nbasis = \"confirmed\"\nstatus = \"verified\"\n";
        let rules = crate::rules::parse_rules(rule, "a.toml", &mut Vec::new());
        let profile = Profile { rules, ..Profile::default() };
        let word = pattern("余白", true, false);
        let made = plan(&project, &profile, &word, "間", Scope::Whole);
        assert_eq!((made.count, made.kept), (1, 1));
        let empty = plan(&project, &profile, &pattern("^", true, true), ">", Scope::Whole);
        // 変更禁止の部分の先頭には入れてよいが、中には入れない。
        assert_eq!(empty.kept, 2);
    }
}
