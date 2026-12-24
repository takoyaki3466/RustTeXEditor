//! TeX の英語の文を、日本語の説明にする辞書。辞書にないものは、推測で訳さない。

use crate::diagnostics::Diagnostic;

/// 直し方の図解。画面には、同じ名前の動く絵を出す。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Diagram {
    Command,
    Brace,
    Environment,
    Math,
    Special,
    File,
    Package,
    Reference,
    Citation,
    Label,
    Columns,
    Overfull,
}

impl Diagram {
    pub const ALL: [(Self, &'static str); 12] = [
        (Self::Command, "command"),
        (Self::Brace, "brace"),
        (Self::Environment, "environment"),
        (Self::Math, "math"),
        (Self::Special, "special"),
        (Self::File, "file"),
        (Self::Package, "package"),
        (Self::Reference, "reference"),
        (Self::Citation, "citation"),
        (Self::Label, "label"),
        (Self::Columns, "columns"),
        (Self::Overfull, "overfull"),
    ];
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Explanation {
    /// 何が起きたか。
    pub message: String,
    /// どう直すか。
    pub hint: &'static str,
    pub diagram: Option<Diagram>,
}

/// TeX の文、説明、直し方、図解。`%` は、どんな文字にも当てはまる所。説明の `{0}`・`{1}` に入る。
/// 上から順に見るので、くわしいものを先に置く。
type Entry = (&'static str, &'static str, &'static str, Option<Diagram>);

#[rustfmt::skip]
const ENTRIES: &[Entry] = &[
    // 命令と環境
    ("Undefined control sequence %", "コマンド「{0}」が定義されていません", "つづりを確かめます。正しければ、その命令を持つパッケージを読み込みます。", Some(Diagram::Command)),
    ("Undefined control sequence", "定義されていないコマンドがあります", "つづりを確かめます。正しければ、その命令を持つパッケージを読み込みます。", Some(Diagram::Command)),
    ("Environment % undefined", "環境「{0}」が定義されていません", "つづりを確かめます。正しければ、その環境を持つパッケージを読み込みます。", None),
    (r"\begin{%} on input line % ended by \end{%}", r"\begin{{0}} が、\end{{2}} で閉じられています", r"\begin と \end の名前をそろえます。", Some(Diagram::Environment)),
    (r"\begin{%} ended by \end{%}", r"\begin{{0}} が、\end{{1}} で閉じられています", r"\begin と \end の名前をそろえます。", Some(Diagram::Environment)),
    ("Command % already defined", "コマンド「{0}」は、もう定義されています", r"別の名前にするか、\renewcommand を使います。", None),
    ("Can be used only in preamble", r"\begin{document} より前にしか書けない命令です", r"\begin{document} より前に移します。", None),
    (r"Missing \begin{document}", r"\begin{document} より前に、本文があります", r"本文を \begin{document} の後に移します。", None),
    ("No counter `%' defined", "カウンタ「{0}」がありません", "カウンタの名前を確かめます。", None),
    ("Counter too large", "番号が大きすぎて、文字で表せません", "番号の形を数字に変えます。", None),
    ("Illegal parameter number in definition of %", "「{0}」の定義で、# の番号が引数の数と合いません", "引数の数と、# の番号をそろえます。", None),
    ("Missing control sequence inserted", "コマンドの名前が要る所に、別のものがあります", r"\newcommand などの直後に、\ から始まる名前を書きます。", None),
    (r"Missing \endcsname inserted", "名前の中に、使えない命令があります", "ラベルや環境の名前から、命令を除きます。", None),
    // 括弧
    ("Runaway argument", "「}」が足りない可能性があります", "命令の「{」に対応する「}」を書きます。", Some(Diagram::Brace)),
    ("Paragraph ended before % was complete", "「{0}」の途中で段落が終わりました。「}」が足りない可能性があります", "命令の「{」に対応する「}」を書きます。", Some(Diagram::Brace)),
    ("File ended while scanning use of %", "「{0}」が閉じないまま、ファイルが終わりました", r"「}」か \end が足りない所を探します。", Some(Diagram::Brace)),
    ("Too many }'s", "「}」が余分です", "「{」と「}」の数をそろえます。", Some(Diagram::Brace)),
    ("Extra }, or forgotten", "「}」が余分か、その前の「$」や「{」が足りません", "開いたものと閉じたものの組を確かめます。", Some(Diagram::Brace)),
    ("Missing } inserted", "「}」が足りません", "命令の「{」に対応する「}」を書きます。", Some(Diagram::Brace)),
    ("Missing { inserted", "「{」が足りません", "命令の中身を「{」と「}」で囲みます。", Some(Diagram::Brace)),
    // 数式
    ("Missing $ inserted", "数式の外で、数式だけの記号を使っています", "数式なら「$」で囲みます。文字として出すなら「\\_」のように書きます。", Some(Diagram::Math)),
    ("% allowed only in math mode", "「{0}」は、数式の中だけで使えます", "「$」で囲みます。", Some(Diagram::Math)),
    ("Display math should end with $$", "「$$」で始めた数式が、「$」1つで閉じています", "閉じるほうも「$$」にします。", Some(Diagram::Math)),
    ("Bad math environment delimiter", "数式の始まりか終わりが、重なっています", r"「\[」と「\]」、「$」の組を確かめます。", None),
    ("Double superscript", "「^」が続けて2つあります", "「{」と「}」で、かかる範囲をはっきりさせます。", None),
    ("Double subscript", "「_」が続けて2つあります", "「{」と「}」で、かかる範囲をはっきりさせます。", None),
    (r"Missing \right", r"\left に対応する \right がありません", r"\right を書きます。片側だけなら「\right.」にします。", None),
    (r"Extra \right", r"\right に対応する \left がありません", r"\left を書きます。片側だけなら「\left.」にします。", None),
    ("Missing delimiter", r"\left や \right の後に、括弧がありません", "括弧を続けて書きます。", None),
    ("Erroneous nesting of equation structures", "数式の環境の中に、別の数式の環境があります", "中のほうを aligned や gathered にします。", None),
    ("% allowed only in paragraph mode", "「{0}」は、数式の中では使えません", "数式の外に出します。", None),
    // 特別な文字
    ("Misplaced alignment tab character &", "「&」は、表の外では「\\&」と書きます", "「&」の前に「\\」を付けます。", Some(Diagram::Special)),
    ("You can't use `macro parameter character #'", "「#」は、本文では「\\#」と書きます", "「#」の前に「\\」を付けます。", Some(Diagram::Special)),
    ("You can't use `%' in %", "「{0}」は、ここでは使えません", "書く場所を確かめます。", None),
    ("Unicode character %", "文字「{0}」は、この TeX では出せません", "その文字を消すか、命令で書きます。使う TeX を変える方法もあります。", None),
    ("Invalid UTF-8 byte", "UTF-8 として読めない文字があります", "文書の文字コードを確かめます。", None),
    // ファイルとパッケージ
    ("File `%.sty' not found", "パッケージ「{0}」がありません", "名前を確かめます。正しければ、TeX の管理ツールで入れます。", Some(Diagram::Package)),
    ("File `%.cls' not found", "文書クラス「{0}」がありません", "名前を確かめます。配布されたものなら、文書と同じフォルダに置きます。", Some(Diagram::File)),
    ("File `%' not found", "ファイル「{0}」がありません", "名前と場所を確かめます。", Some(Diagram::File)),
    ("Unknown graphics extension: %", "「{0}」の形の画像は、この TeX では読めません", "PDF・PNG・JPEG に変えます。", None),
    ("Cannot determine size of graphic in %", "画像「{0}」の大きさがわかりません", "使う TeX に合った形の画像に変えます。", None),
    ("Option clash for package %", "パッケージ「{0}」を、違う指定で2回読み込んでいます", "読み込みを1つにまとめます。", None),
    ("Unknown option `%' for package `%'", "パッケージ「{1}」に、指定「{0}」はありません", "指定の名前を確かめます。", None),
    ("The font \"%\" cannot be found", "フォント「{0}」がありません", "フォントの名前を確かめます。", None),
    // 表
    ("Extra alignment tab", "表の列が、列指定より多くあります", "「&」の数を、列指定に合わせます。", Some(Diagram::Columns)),
    (r"Misplaced \noalign", r"表の罫線の命令が、行の途中にあります", r"罫線の命令を、「\\」の後に書きます。", None),
    (r"Misplaced \omit", r"\multicolumn が、セルの途中にあります", r"\multicolumn を、セルの最初に書きます。", None),
    ("Illegal pream-token (%)", "列指定に、使えない文字「{0}」があります", "l・c・r などを使います。", None),
    ("Illegal character in array arg", "列指定に、使えない文字があります", "l・c・r などを使います。", None),
    // 図・表の置き場所と箇条書き
    (r"\caption outside float", r"\caption が、図や表の外にあります", "figure か table の中に入れます。", None),
    ("Not in outer par mode", "図や表を、置けない所に書いています", "ほかの図・表や箱の外に出します。", None),
    ("Float(s) lost", "図や表を置けず、なくなりました", "箱や脚注の外に出します。", None),
    ("Too many unprocessed floats", "まだ置けていない図や表が、多すぎます", r"途中に \clearpage を入れます。", None),
    (r"perhaps a missing \item", r"箇条書きに \item がない可能性があります", r"最初の項目の前に \item を書きます。", None),
    (r"Lonely \item", r"\item が、箇条書きの外にあります", "itemize か enumerate の中に入れます。", None),
    ("Too deeply nested", "箇条書きの入れ子が、深すぎます", "段を減らします。", None),
    ("There's no line here to end", "改行するもとの行がありません", r"「\\」を消します。空きが要るなら \vspace を使います。", None),
    // 長さ
    ("Missing number, treated as zero", "数が要る所に、数がありません", "長さや番号を数で書きます。", None),
    ("Illegal unit of measure", "長さの単位がないか、違っています", "cm・mm・pt などの単位を付けます。", None),
    ("Dimension too large", "長さが大きすぎます", "画像や図の大きさを確かめます。", None),
    // 文字どおりに出す命令
    (r"\verb ended by end of line", r"\verb が、行の中で閉じていません", "始まりと同じ記号で閉じます。", None),
    (r"\verb illegal in", r"\verb は、ほかの命令の中では使えません", r"\texttt を使います。", None),
    // 色
    ("Undefined color `%'", "色「{0}」が定義されていません", r"色の名前を確かめるか、\definecolor で決めます。", None),
    // 終わり方
    ("TeX capacity exceeded, sorry [%]", "TeX が扱える量を超えました（{0}）", "自分自身を呼び出す命令がないか確かめます。", None),
    ("Emergency stop", "TeX が、途中で止まりました", "ほかのエラーを先に直します。", None),
    ("Fatal error occurred", "TeX が、途中で止まりました", "ほかのエラーを先に直します。", None),
    // 注意
    ("Font shape `%' undefined", "この太さや傾きの書体がなく、別の書体で出ています", "見た目に問題がなければ、そのままでかまいません。", None),
    ("Some font shapes were not available", "ない書体があり、別の書体で出ています", "見た目に問題がなければ、そのままでかまいません。", None),
    ("float specifier changed to", "指定した位置に置けず、図や表の位置が変わりました", "そのままでよければ、直さなくてかまいません。", None),
    ("Float too large for page by %pt", "図や表が、1ページに入りません", "小さくするか、分けます。", None),
    ("Token not allowed in a PDF string", "見出しの中の命令が、PDF のしおりに出ません", r"\texorpdfstring で、しおり用の文字を書きます。", None),
    ("Unused global option(s)", "文書クラスの指定に、使われていないものがあります", "名前を確かめます。", None),
    ("Empty `thebibliography' environment", "参考文献の一覧が空です", "文献を加えるか、一覧を消します。", None),
    (r"No \title given", "題がありません", r"\title を書きます。", None),
    (r"No \author given", "著者名がありません", r"\author を書きます。", None),
    ("Command % invalid in math mode", "「{0}」は、数式の中では効きません", "数式の外に出すか、数式用の命令に変えます。", None),
];

/// `%` の所に当てはまった文字。当てはまらなければ `None`。
fn matched<'a>(pattern: &str, text: &'a str) -> Option<Vec<&'a str>> {
    let mut parts = pattern.split('%');
    let first = parts.next()?;
    let mut rest = &text[text.find(first)?..][first.len()..];
    let mut found = Vec::new();
    // `%` から始まるときは、パッケージ名などの前置きを除く。
    if first.is_empty() {
        rest = rest.rsplit_once("Error: ").map_or(rest, |(_, rest)| rest);
    }
    for part in parts {
        let end =
            if part.is_empty() { rest.find('\n').unwrap_or(rest.len()) } else { rest.find(part)? };
        found.push(rest[..end].trim().trim_end_matches('.').trim_end());
        rest = &rest[end + part.len()..];
    }
    Some(found)
}

/// TeX の文の説明。
pub fn explain(text: &str) -> Option<Explanation> {
    // 引用符の書き方は、LaTeX の版で違う。
    let text = &text.replace('`', "'");
    ENTRIES.iter().find_map(|(pattern, message, hint, diagram)| {
        let pattern = pattern.replace('`', "'");
        let found = matched(&pattern, text)?;
        if found.iter().any(|part| part.is_empty()) {
            return None;
        }
        let mut message = (*message).to_owned();
        for (number, part) in found.iter().enumerate() {
            message = message.replace(&format!("{{{number}}}"), part);
        }
        Some(Explanation { message, hint, diagram: *diagram })
    })
}

/// 問題に合う図解。
pub fn diagram(problem: &Diagnostic) -> Option<Diagram> {
    Some(match problem.rule.as_str() {
        "brace" => Diagram::Brace,
        "environment" => Diagram::Environment,
        "math" => Diagram::Math,
        "missing-file" => Diagram::File,
        "reference" | "tex-reference" => Diagram::Reference,
        "citation" | "tex-citation" => Diagram::Citation,
        "label" | "tex-label" => Diagram::Label,
        "overfull" | "overfull-table" => Diagram::Overfull,
        "tex-error" => return explain(&problem.detail)?.diagram,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_messages_are_explained() {
        let text = |tex: &str| explain(tex).unwrap().message;
        assert_eq!(
            text(r"Undefined control sequence \foo"),
            r"コマンド「\foo」が定義されていません"
        );
        assert_eq!(
            text(r"LaTeX Error: \begin{figure} on input line 3 ended by \end{table}."),
            r"\begin{figure} が、\end{table} で閉じられています"
        );
        assert_eq!(text("LaTeX Error: File `a.sty' not found."), "パッケージ「a」がありません");
        assert_eq!(text("LaTeX Error: File `a.png' not found."), "ファイル「a.png」がありません");
        assert_eq!(
            text(r"LaTeX Error: \mathbf allowed only in math mode."),
            r"「\mathbf」は、数式の中だけで使えます"
        );
    }

    #[test]
    fn unknown_messages_are_left_alone() {
        assert_eq!(explain("Package foo Error: Something nobody has seen."), None);
        assert_eq!(explain(""), None);
        assert_eq!(explain("日本語の文"), None);
    }
}
