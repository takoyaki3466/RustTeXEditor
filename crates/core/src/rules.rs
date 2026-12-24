//! テンプレートの規則。宣言だけを読み、決められた種類の動作しか受け付けない。

use std::collections::{BTreeMap, BTreeSet};

use toml::{Table, Value};

use crate::index::Syntax;

pub const SCHEMA: i64 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
    Info,
}

/// 規則やパッケージを読んだときに見つかったこと。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Issue {
    pub severity: Severity,
    /// 規則の ID、またはファイル名。
    pub place: String,
    pub message: String,
}

impl Issue {
    pub fn error(place: impl Into<String>, message: impl Into<String>) -> Self {
        Self { severity: Severity::Error, place: place.into(), message: message.into() }
    }

    pub fn warning(place: impl Into<String>, message: impl Into<String>) -> Self {
        Self { severity: Severity::Warning, place: place.into(), message: message.into() }
    }
}

macro_rules! names {
    ($(#[$meta:meta])* $name:ident { $($variant:ident = $text:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
        pub enum $name { $($variant),+ }

        impl $name {
            pub const NAMES: &[&str] = &[$($text),+];

            pub fn parse(text: &str) -> Option<Self> {
                match text { $($text => Some(Self::$variant),)+ _ => None }
            }

            pub fn name(self) -> &'static str {
                match self { $(Self::$variant => $text),+ }
            }
        }
    };
}

names!(
    /// どこまで自動で変えてよいか。
    Apply {
        SafeAuto = "safe_auto",
        PreviewRequired = "preview_required",
        SuggestOnly = "suggest_only",
        Unsupported = "unsupported",
    }
);
names!(
    /// 何にもとづく規則か。
    Basis { Confirmed = "confirmed", Inferred = "inferred", Unverified = "unverified" }
);
names!(
    Status {
        Verified = "verified",
        Unverified = "unverified",
        Partial = "partial",
        Unsupported = "unsupported",
    }
);
names!(Punctuation { Comma = "comma", Kuten = "kuten" });
names!(Position { Above = "above", Below = "below" });
names!(CodeBackend { Listings = "listings", Minted = "minted" });
names!(
    /// 図表の置き方。
    Placement { Near = "near", Barrier = "barrier", Fixed = "fixed" }
);
names!(
    TableFix {
        Wrap = "wrap",
        ColumnWidth = "column_width",
        ColumnSpace = "column_space",
        FontSize = "font_size",
        Shrink = "shrink",
        Landscape = "landscape",
        Split = "split",
    }
);

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Heading {
        command: String,
        level: u8,
    },
    Reference {
        command: String,
        prefix: String,
    },
    TextArgument {
        command: String,
        arguments: Vec<usize>,
    },
    VerbatimEnvironment {
        name: String,
    },
    /// `from` を含む行から `to` を含む行まで（次の行から後ろの最初のもの）を変えない。
    ProtectRegion {
        from: String,
        to: String,
    },
    /// どちらかの形にそろえる。`style` がなければ、混ざらなければよい。
    Punctuation {
        style: Option<Punctuation>,
    },
    CaptionPosition {
        target: String,
        position: Position,
    },
    CaptionSpacing {
        above: String,
        below: String,
    },
    RequireSection {
        titles: Vec<String>,
    },
    HeadingDepth {
        level: u8,
    },
    /// 図・表は、本文で参照する。
    RequireReference {
        targets: Vec<String>,
    },
    CodeFrame,
    Code {
        backends: Vec<CodeBackend>,
        external: bool,
        /// ページの途中で切ってよいか。書かれていなければ、わからない。
        page_break: Option<bool>,
    },
    PlaceFloat {
        method: Placement,
        option: String,
        package: Option<String>,
    },
    Url {
        command: String,
        package: Option<String>,
    },
    TableFixes {
        allowed: Vec<TableFix>,
        smallest: String,
    },
    /// 使ってはいけない命令。代わりがあれば、そのまま置き換えられる。
    ForbidCommand {
        command: String,
        replacement: Option<String>,
    },
    /// 必ず要る命令。`inside` があれば、その環境の1つずつに要る。
    RequireCommand {
        command: String,
        inside: Vec<String>,
    },
    /// 節は、この順に並べる。ここにない節は、どこにあってもよい。
    SectionOrder {
        titles: Vec<String>,
    },
    /// 題の終わりに、この文字を書かない。
    TitleEnd {
        targets: Vec<String>,
        ban: String,
    },
    /// `before` に続く `command` を、`before` ごと `to` に書き換える。
    RewriteCommand {
        command: String,
        before: String,
        to: String,
    },
    /// ページの途中で切らないもの。
    OnePage {
        targets: Vec<String>,
    },
}

impl Action {
    pub const KINDS: &[&str] = &[
        "heading",
        "reference",
        "text_argument",
        "verbatim_environment",
        "protect_region",
        "punctuation",
        "caption_position",
        "caption_spacing",
        "require_section",
        "heading_depth",
        "require_reference",
        "code_frame",
        "code",
        "place_float",
        "url",
        "table_fixes",
        "forbid_command",
        "require_command",
        "section_order",
        "title_end",
        "rewrite_command",
        "one_page",
    ];

    /// 同じことを決める規則どうしの、衝突を見つけるための名前。
    fn slot(&self) -> Option<String> {
        Some(match self {
            Self::Heading { command, .. } => format!("heading {command}"),
            Self::Reference { command, .. } => format!("reference {command}"),
            Self::TextArgument { command, .. } => format!("text {command}"),
            Self::Punctuation { .. } => "punctuation".into(),
            Self::CaptionPosition { target, .. } => format!("caption {target}"),
            Self::HeadingDepth { .. } => "depth".into(),
            Self::Code { .. } => "code".into(),
            Self::PlaceFloat { method, .. } => format!("float {}", method.name()),
            Self::TableFixes { .. } => "table".into(),
            Self::CaptionSpacing { .. } => "spacing".into(),
            Self::ForbidCommand { command, .. } => format!("forbid {command}"),
            Self::SectionOrder { .. } => "order".into(),
            Self::TitleEnd { .. } => "title_end".into(),
            Self::RewriteCommand { command, before, .. } => format!("rewrite {before} {command}"),
            Self::OnePage { .. } => "one_page".into(),
            _ => return None,
        })
    }
}

/// 文書がこの条件に合うときだけ使う。空の項目は問わない。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Condition {
    pub class: Vec<String>,
    pub package: Vec<String>,
    pub engine: Vec<String>,
    pub environment: Vec<String>,
}

impl Condition {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// 条件を確かめるための、文書のようす。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    pub class: Option<String>,
    pub packages: BTreeSet<String>,
    pub engine: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Rule {
    pub id: String,
    pub description: String,
    pub action: Action,
    pub apply: Apply,
    /// 下の層で変えられない。
    pub required: bool,
    pub basis: Basis,
    pub status: Status,
    /// 何に書いてあったか。
    pub source: String,
    pub when: Condition,
    pub except: Condition,
    pub needs: Vec<String>,
    pub tests: Vec<String>,
    /// `id@版`。読み込んだ後に入れる。
    pub package: String,
}

impl Rule {
    pub fn is_active(&self) -> bool {
        matches!(self.status, Status::Verified | Status::Partial)
            && self.basis != Basis::Unverified
            && self.apply != Apply::Unsupported
    }

    pub fn holds(&self, facts: &Facts) -> bool {
        let class =
            |names: &[String]| facts.class.as_ref().is_some_and(|class| names.contains(class));
        let package = |names: &[String]| names.iter().any(|name| facts.packages.contains(name));
        let engine =
            |names: &[String]| facts.engine.as_ref().is_some_and(|engine| names.contains(engine));
        (self.when.class.is_empty() || class(&self.when.class))
            && (self.when.package.is_empty() || package(&self.when.package))
            && (self.when.engine.is_empty() || engine(&self.when.engine))
            && !class(&self.except.class)
            && !package(&self.except.package)
            && !engine(&self.except.engine)
    }
}

/// 表から1つずつ取り出し、残ったものを「知らない項目」として警告する。
pub(crate) struct Reader<'a> {
    pub table: Table,
    pub place: String,
    pub issues: &'a mut Vec<Issue>,
    pub failed: bool,
}

impl<'a> Reader<'a> {
    pub fn new(table: Table, place: impl Into<String>, issues: &'a mut Vec<Issue>) -> Self {
        Self { table, place: place.into(), issues, failed: false }
    }

    pub fn fail(&mut self, message: impl Into<String>) {
        self.failed = true;
        self.issues.push(Issue::error(self.place.clone(), message));
    }

    pub fn text(&mut self, key: &str) -> String {
        match self.table.remove(key) {
            None => String::new(),
            Some(Value::String(text)) => text,
            Some(_) => {
                self.fail(format!("{key} は文字列で書きます"));
                String::new()
            }
        }
    }

    pub fn required(&mut self, key: &str) -> String {
        let text = self.text(key);
        if text.trim().is_empty() && !self.failed {
            self.fail(format!("{key} がありません"));
        }
        text
    }

    pub fn list(&mut self, key: &str) -> Vec<String> {
        match self.table.remove(key) {
            None => Vec::new(),
            Some(Value::Array(items)) if items.iter().all(Value::is_str) => {
                items.iter().filter_map(Value::as_str).map(str::to_owned).collect()
            }
            Some(_) => {
                self.fail(format!("{key} は文字列の並びで書きます"));
                Vec::new()
            }
        }
    }

    pub fn flag(&mut self, key: &str, default: bool) -> bool {
        match self.table.remove(key) {
            None => default,
            Some(Value::Boolean(value)) => value,
            Some(_) => {
                self.fail(format!("{key} は true か false で書きます"));
                default
            }
        }
    }

    pub fn number(&mut self, key: &str, limit: std::ops::RangeInclusive<i64>) -> i64 {
        match self.table.remove(key) {
            Some(Value::Integer(value)) if limit.contains(&value) => value,
            _ => {
                self.fail(format!(
                    "{key} は {} から {} の数で書きます",
                    limit.start(),
                    limit.end()
                ));
                *limit.start()
            }
        }
    }

    pub fn choice<T>(
        &mut self,
        key: &str,
        parse: impl Fn(&str) -> Option<T>,
        names: &[&str],
        default: Option<T>,
    ) -> Option<T> {
        let text = self.text(key);
        if text.is_empty() {
            if default.is_none() && !self.failed {
                self.fail(format!("{key} がありません"));
            }
            return default;
        }
        let value = parse(&text);
        if value.is_none() {
            self.fail(format!("{key} の「{text}」は使えません（{}）", names.join("、")));
        }
        value
    }

    pub fn section(&mut self, key: &str) -> Table {
        match self.table.remove(key) {
            None => Table::new(),
            Some(Value::Table(table)) => table,
            Some(_) => {
                self.fail(format!("{key} は表で書きます"));
                Table::new()
            }
        }
    }

    pub fn finish(self) -> bool {
        for key in self.table.keys() {
            self.issues.push(Issue::warning(
                self.place.clone(),
                format!("知らない項目「{key}」は使いません"),
            ));
        }
        !self.failed
    }
}

/// 規則のファイルを読む。間違った規則は外し、理由を `issues` に残す。
pub fn parse_rules(text: &str, file: &str, issues: &mut Vec<Issue>) -> Vec<Rule> {
    let mut table: Table = match text.parse() {
        Ok(table) => table,
        Err(error) => {
            issues.push(Issue::error(file, format!("TOML として読めません（{error}）")));
            return Vec::new();
        }
    };
    let rules = match table.remove("rule") {
        Some(Value::Array(rules)) => rules,
        None => Vec::new(),
        Some(_) => {
            issues.push(Issue::error(file, "規則は [[rule]] で書きます"));
            return Vec::new();
        }
    };
    Reader::new(table, file, issues).finish();
    rules
        .into_iter()
        .enumerate()
        .filter_map(|(number, value)| match value {
            Value::Table(table) => {
                parse_rule(table, &format!("{file} の {} 番目", number + 1), issues)
            }
            _ => None,
        })
        .collect()
}

fn parse_rule(table: Table, place: &str, issues: &mut Vec<Issue>) -> Option<Rule> {
    let id = table.get("id").and_then(Value::as_str).unwrap_or(place).to_owned();
    let mut reader = Reader::new(table, id, issues);
    let id = reader.required("id");
    let description = reader.text("description");
    let kind = reader.required("action");
    let action = parse_action(&kind, &mut reader);
    let apply = reader.choice("apply", Apply::parse, Apply::NAMES, Some(Apply::PreviewRequired));
    let basis = reader.choice("basis", Basis::parse, Basis::NAMES, Some(Basis::Unverified));
    let status = reader.choice("status", Status::parse, Status::NAMES, Some(Status::Unverified));
    let required = reader.flag("required", false);
    let source = reader.text("source");
    let needs = reader.list("needs");
    let tests = reader.list("tests");
    let when = reader.section("when");
    let except = reader.section("except");
    let place = reader.place.clone();
    let complete = reader.finish();
    let mut valid = true;
    let mut condition = |table: Table| {
        let mut reader = Reader::new(table, place.clone(), issues);
        let condition = Condition {
            class: reader.list("class"),
            package: reader.list("package"),
            engine: reader.list("engine"),
            environment: reader.list("environment"),
        };
        // 知らない条件を無視すると、使ってはいけない場面で使ってしまう。
        for key in std::mem::take(&mut reader.table).keys() {
            reader.fail(format!("知らない条件「{key}」があるため、この規則は使いません"));
        }
        valid &= reader.finish();
        condition
    };
    let (when, except) = (condition(when), condition(except));
    (complete && valid).then_some(())?;
    Some(Rule {
        id,
        description,
        action: action?,
        apply: apply?,
        required,
        basis: basis?,
        status: status?,
        source,
        when,
        except,
        needs,
        tests,
        package: String::new(),
    })
}

fn parse_action(kind: &str, reader: &mut Reader<'_>) -> Option<Action> {
    let command = |reader: &mut Reader<'_>, key: &str| {
        let name = reader.required(key);
        let name = name.trim_start_matches('\\').to_owned();
        if !name.is_empty() && !name.chars().all(|c| c.is_ascii_alphabetic() || c == '@') {
            reader.fail(format!("{key} の「{name}」はコマンドの名前ではありません"));
        }
        name
    };
    let choices = |reader: &mut Reader<'_>, key: &str, names: &[&str]| {
        let list = reader.list(key);
        for item in &list {
            if !names.contains(&item.as_str()) {
                reader.fail(format!("{key} の「{item}」は使えません（{}）", names.join("、")));
            }
        }
        list
    };
    let some = |reader: &mut Reader<'_>, key: &str, names: &[&str]| {
        let list = choices(reader, key, names);
        if list.is_empty() && !reader.failed {
            reader.fail(format!("{key} がありません"));
        }
        list
    };
    let package = |reader: &mut Reader<'_>| {
        let name = reader.text("package");
        if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            reader.fail(format!("package の「{name}」はパッケージの名前ではありません"));
        }
        Some(name).filter(|name| !name.is_empty())
    };
    Some(match kind {
        "heading" => Action::Heading {
            command: command(reader, "command"),
            level: reader.number("level", 0..=6) as u8,
        },
        "reference" => {
            Action::Reference { command: command(reader, "command"), prefix: reader.text("prefix") }
        }
        "text_argument" => Action::TextArgument {
            command: command(reader, "command"),
            arguments: {
                match reader.table.remove("arguments") {
                    Some(Value::Array(items))
                        if items.iter().all(|item| {
                            item.as_integer().is_some_and(|n| (1..=9).contains(&n))
                        }) =>
                    {
                        items
                            .iter()
                            .filter_map(Value::as_integer)
                            .map(|number| number as usize)
                            .collect()
                    }
                    _ => {
                        reader.fail("arguments は 1 から 9 の数の並びで書きます");
                        Vec::new()
                    }
                }
            },
        },
        "verbatim_environment" => {
            Action::VerbatimEnvironment { name: reader.required("environment") }
        }
        "protect_region" => {
            Action::ProtectRegion { from: reader.required("from"), to: reader.required("to") }
        }
        "punctuation" => {
            let style = reader.text("style");
            let style = match (style.as_str(), Punctuation::parse(&style)) {
                ("", _) => None,
                (_, Some(style)) => Some(style),
                _ => {
                    reader.fail(format!("style の「{style}」は使えません（comma、kuten）"));
                    None
                }
            };
            Action::Punctuation { style }
        }
        "caption_position" => Action::CaptionPosition {
            target: reader.choice(
                "target",
                |text| matches!(text, "figure" | "table").then(|| text.to_owned()),
                &["figure", "table"],
                None,
            )?,
            position: reader.choice("position", Position::parse, Position::NAMES, None)?,
        },
        "caption_spacing" => Action::CaptionSpacing {
            above: reader.required("above"),
            below: reader.required("below"),
        },
        "require_section" => {
            let titles = reader.list("titles");
            if titles.is_empty() && !reader.failed {
                reader.fail("titles がありません");
            }
            Action::RequireSection { titles }
        }
        "heading_depth" => Action::HeadingDepth { level: reader.number("level", 0..=6) as u8 },
        "require_reference" => Action::RequireReference {
            targets: choices(reader, "targets", &["figure", "table", "equation"]),
        },
        "code_frame" => Action::CodeFrame,
        "code" => Action::Code {
            backends: choices(reader, "backends", CodeBackend::NAMES)
                .iter()
                .filter_map(|name| CodeBackend::parse(name))
                .collect(),
            external: reader.flag("external", true),
            page_break: reader
                .table
                .contains_key("page_break")
                .then(|| reader.flag("page_break", true)),
        },
        "place_float" => Action::PlaceFloat {
            method: reader.choice("method", Placement::parse, Placement::NAMES, None)?,
            option: {
                let option = reader.text("option");
                if !option.chars().all(|c| "htbpH!".contains(c)) {
                    reader.fail(format!("option の「{option}」は使えません"));
                }
                option
            },
            package: package(reader),
        },
        "url" => Action::Url { command: command(reader, "command"), package: package(reader) },
        "table_fixes" => Action::TableFixes {
            allowed: choices(reader, "allowed", TableFix::NAMES)
                .iter()
                .filter_map(|name| TableFix::parse(name))
                .collect(),
            smallest: reader.choice(
                "smallest",
                |text| FONT_SIZES.contains(&text).then(|| text.to_owned()),
                FONT_SIZES,
                Some("small".to_owned()),
            )?,
        },
        "forbid_command" => Action::ForbidCommand {
            command: command(reader, "command"),
            replacement: match reader.table.contains_key("replacement") {
                true => Some(command(reader, "replacement")),
                false => None,
            },
        },
        "require_command" => Action::RequireCommand {
            command: command(reader, "command"),
            inside: reader.list("inside"),
        },
        "section_order" => Action::SectionOrder {
            titles: {
                let titles = reader.list("titles");
                if titles.len() < 2 && !reader.failed {
                    reader.fail("titles は2つ以上書きます");
                }
                titles
            },
        },
        "title_end" => Action::TitleEnd {
            targets: some(reader, "targets", &["heading", "figure", "table"]),
            ban: reader.required("ban"),
        },
        "rewrite_command" => Action::RewriteCommand {
            command: command(reader, "command"),
            before: reader.text("before"),
            to: command(reader, "to"),
        },
        "one_page" => Action::OnePage { targets: some(reader, "targets", &["figure", "table"]) },
        _ => {
            if !kind.is_empty() {
                reader.fail(format!("動作「{kind}」は使えません"));
            }
            return None;
        }
    })
}

/// 大きい順。
pub const FONT_SIZES: &[&str] = &["normalsize", "small", "footnotesize", "scriptsize", "tiny"];

/// 上から順に重ねた規則。
#[derive(Clone, Debug, Default)]
pub struct Profile {
    pub rules: Vec<Rule>,
    /// 上の必須の規則と食い違うため、使わなかった規則。
    pub conflicts: Vec<Issue>,
    /// 下の層で置き換えた規則。前が下、後ろが上。
    pub replaced: Vec<(Rule, Rule)>,
}

impl Profile {
    /// `layers` は上（継承元）から下の順。
    pub fn merge(layers: Vec<Vec<Rule>>) -> Self {
        let mut profile = Self::default();
        let mut slots: BTreeMap<String, usize> = BTreeMap::new();
        for rule in layers.into_iter().flatten() {
            let known = rule
                .action
                .slot()
                .filter(|_| rule.when.is_empty())
                .map(|slot| (slots.get(&slot).copied(), slot));
            match known {
                Some((Some(at), _)) => {
                    let upper = &profile.rules[at];
                    if upper.required && upper.action != rule.action {
                        profile.conflicts.push(Issue::error(
                            rule.id.clone(),
                            format!(
                                "必須の規則「{}」（{}）と食い違います",
                                upper.id, upper.package
                            ),
                        ));
                    } else if !upper.required || rule.required {
                        if upper.package != rule.package {
                            profile.replaced.push((rule.clone(), upper.clone()));
                        }
                        profile.rules[at] = rule;
                    }
                }
                Some((None, slot)) => {
                    // 使わない規則が、下の層を止めてはいけない。
                    if rule.is_active() {
                        slots.insert(slot, profile.rules.len());
                    }
                    profile.rules.push(rule);
                }
                None => profile.rules.push(rule),
            }
        }
        profile
    }

    pub fn active<'a>(&'a self, facts: &'a Facts) -> impl Iterator<Item = &'a Rule> {
        self.rules.iter().filter(|rule| rule.is_active() && rule.holds(facts))
    }

    /// 規則で足されたコマンドを、認識するものに加える。
    pub fn syntax(&self, facts: &Facts) -> Syntax {
        let mut syntax = Syntax::default();
        for rule in self.active(facts) {
            match &rule.action {
                Action::Heading { command, level } => {
                    syntax.headings.insert(command.clone(), *level);
                    syntax.text_arguments.insert(command.clone(), vec![1]);
                }
                Action::Reference { command, .. } => {
                    if !syntax.references.contains(command) {
                        syntax.references.push(command.clone());
                    }
                }
                Action::TextArgument { command, arguments } => {
                    syntax.text_arguments.insert(command.clone(), arguments.clone());
                }
                Action::VerbatimEnvironment { name } => {
                    syntax.verbatim.0.push(name.as_str().into());
                }
                _ => {}
            }
        }
        syntax
    }

    /// テンプレートが決めている句読点と、それが必須かどうか。
    pub fn punctuation<'a>(&'a self, facts: &'a Facts) -> Option<(Option<Punctuation>, &'a Rule)> {
        self.active(facts).find_map(|rule| match rule.action {
            Action::Punctuation { style } => Some((style, rule)),
            _ => None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> (Vec<Rule>, Vec<Issue>) {
        let mut issues = Vec::new();
        let rules = parse_rules(text, "rules/a.toml", &mut issues);
        (rules, issues)
    }

    const GOOD: &str = "status = \"verified\"\nbasis = \"confirmed\"\n";

    #[test]
    fn unknown_action_is_refused_and_unknown_field_is_warned() {
        let (rules, issues) = parse(&format!(
            "[[rule]]\nid = \"a\"\naction = \"run_command\"\ncommand = \"rm\"\n\
             [[rule]]\nid = \"b\"\naction = \"heading_depth\"\nlevel = 4\ncolour = \"red\"\n{GOOD}"
        ));
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].id, "b");
        assert!(issues.iter().any(|i| i.severity == Severity::Error && i.place == "a"));
        assert!(issues.iter().any(|i| i.severity == Severity::Warning && i.place == "b"));
    }

    #[test]
    fn unknown_condition_disables_the_rule() {
        let (rules, issues) = parse(
            "[[rule]]\nid = \"a\"\naction = \"code_frame\"\n[rule.when]\nmoon = [\"full\"]\n",
        );
        assert!(rules.is_empty());
        assert_eq!(issues.len(), 1);
    }

    #[test]
    fn rules_are_inactive_until_verified() {
        let (rules, _) = parse("[[rule]]\nid = \"a\"\naction = \"code_frame\"\n");
        assert_eq!(rules[0].status, Status::Unverified);
        assert!(!rules[0].is_active());
    }

    #[test]
    fn lower_layer_cannot_override_a_required_rule() {
        let rule = |id: &str, style: &str, required: bool| {
            parse(&format!(
                "[[rule]]\nid = \"{id}\"\naction = \"punctuation\"\nstyle = \"{style}\"\nrequired = {required}\n{GOOD}"
            ))
            .0
        };
        let facts = Facts::default();
        let profile = Profile::merge(vec![rule("up", "comma", true), rule("down", "kuten", false)]);
        assert_eq!(profile.conflicts.len(), 1);
        assert_eq!(profile.punctuation(&facts).unwrap().0, Some(Punctuation::Comma));
        let profile =
            Profile::merge(vec![rule("up", "comma", false), rule("down", "kuten", false)]);
        assert!(profile.conflicts.is_empty());
        assert_eq!(profile.punctuation(&facts).unwrap().0, Some(Punctuation::Kuten));
    }

    #[test]
    fn conditions_choose_by_class_and_package() {
        let (rules, _) = parse(&format!(
            "[[rule]]\nid = \"a\"\naction = \"code_frame\"\n{GOOD}[rule.when]\nclass = [\"x\"]\n[rule.except]\npackage = [\"y\"]\n"
        ));
        let mut facts = Facts { class: Some("x".into()), ..Facts::default() };
        assert!(rules[0].holds(&facts));
        facts.packages.insert("y".into());
        assert!(!rules[0].holds(&facts));
    }

    #[test]
    fn bad_values_are_refused() {
        for body in [
            "action = \"heading\"\ncommand = \"a b\"\nlevel = 2",
            "action = \"heading\"\ncommand = \"a\"\nlevel = 99",
            "action = \"place_float\"\nmethod = \"fixed\"\noption = \"H]{x}\"",
            "action = \"url\"\ncommand = \"url\"\npackage = \"a}\\\\input{b\"",
            "action = \"table_fixes\"\nallowed = [\"delete\"]",
            "action = \"forbid_command\"\ncommand = \"bf\"\nreplacement = \"a}b\"",
            "action = \"rewrite_command\"\ncommand = \"ref\"",
            "action = \"section_order\"\ntitles = [\"a\"]",
            "action = \"title_end\"\ntargets = [\"heading\"]",
            "action = \"one_page\"\ntargets = [\"code\"]",
        ] {
            let (rules, issues) = parse(&format!("[[rule]]\nid = \"a\"\n{body}\n"));
            assert!(rules.is_empty(), "{body}");
            assert!(!issues.is_empty(), "{body}");
        }
    }
}
