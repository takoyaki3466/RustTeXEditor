//! 数式の記号の表。補完の候補と、数式の画面の「記号の表」で使う。

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Greek,
    Operator,
    Relation,
    Arrow,
    Function,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Symbol {
    /// `\` を除いた命令の名前。
    pub command: &'static str,
    /// 画面に出す形。
    pub sign: &'static str,
    pub label: &'static str,
    /// 要るパッケージ。なければ空。
    pub package: &'static str,
    pub group: Group,
}

const fn symbol(
    group: Group,
    command: &'static str,
    sign: &'static str,
    label: &'static str,
    package: &'static str,
) -> Symbol {
    Symbol { command, sign, label, package, group }
}

macro_rules! table {
    ($($group:ident { $($command:literal $sign:literal $label:literal $($package:literal)?),+ $(,)? })+) => {
        pub const SYMBOLS: &[Symbol] = &[
            $($(symbol(Group::$group, $command, $sign, $label, concat!($($package)?))),+),+
        ];
    };
}

table! {
    Greek {
        "alpha" "α" "アルファ",
        "beta" "β" "ベータ",
        "gamma" "γ" "ガンマ",
        "delta" "δ" "デルタ",
        "epsilon" "ϵ" "イプシロン",
        "varepsilon" "ε" "イプシロン（別の形）",
        "zeta" "ζ" "ゼータ",
        "eta" "η" "イータ",
        "theta" "θ" "シータ",
        "vartheta" "ϑ" "シータ（別の形）",
        "iota" "ι" "イオタ",
        "kappa" "κ" "カッパ",
        "lambda" "λ" "ラムダ",
        "mu" "μ" "ミュー",
        "nu" "ν" "ニュー",
        "xi" "ξ" "クサイ",
        "pi" "π" "パイ",
        "rho" "ρ" "ロー",
        "sigma" "σ" "シグマ",
        "tau" "τ" "タウ",
        "upsilon" "υ" "ウプシロン",
        "phi" "ϕ" "ファイ",
        "varphi" "φ" "ファイ（別の形）",
        "chi" "χ" "カイ",
        "psi" "ψ" "プサイ",
        "omega" "ω" "オメガ",
        "Gamma" "Γ" "大文字のガンマ",
        "Delta" "Δ" "大文字のデルタ",
        "Theta" "Θ" "大文字のシータ",
        "Lambda" "Λ" "大文字のラムダ",
        "Xi" "Ξ" "大文字のクサイ",
        "Pi" "Π" "大文字のパイ",
        "Sigma" "Σ" "大文字のシグマ",
        "Upsilon" "Υ" "大文字のウプシロン",
        "Phi" "Φ" "大文字のファイ",
        "Psi" "Ψ" "大文字のプサイ",
        "Omega" "Ω" "大文字のオメガ",
    }
    Operator {
        "times" "×" "掛ける",
        "div" "÷" "割る",
        "pm" "±" "プラスマイナス",
        "mp" "∓" "マイナスプラス",
        "cdot" "⋅" "中点の掛け算",
        "ast" "∗" "アスタリスク",
        "circ" "∘" "合成、度",
        "bullet" "∙" "黒丸",
        "oplus" "⊕" "直和、排他的論理和",
        "ominus" "⊖" "丸の引き算",
        "otimes" "⊗" "テンソル積",
        "odot" "⊙" "丸の中点",
        "cap" "∩" "共通部分",
        "cup" "∪" "和集合",
        "setminus" "∖" "差集合",
        "wedge" "∧" "かつ",
        "vee" "∨" "または",
        "neg" "¬" "否定",
        "infty" "∞" "無限大",
        "partial" "∂" "偏微分",
        "nabla" "∇" "ナブラ",
        "forall" "∀" "すべての",
        "exists" "∃" "存在する",
        "emptyset" "∅" "空集合",
        "angle" "∠" "角",
        "triangle" "△" "三角形",
        "hbar" "ℏ" "換算プランク定数",
        "ell" "ℓ" "筆記体のエル",
        "Re" "ℜ" "実部",
        "Im" "ℑ" "虚部",
        "prime" "′" "プライム",
        "ldots" "…" "下の点々",
        "cdots" "⋯" "中央の点々",
        "vdots" "⋮" "縦の点々",
        "ddots" "⋱" "斜めの点々",
        "therefore" "∴" "ゆえに" "amssymb",
        "because" "∵" "なぜならば" "amssymb",
    }
    Relation {
        "leq" "≤" "以下",
        "geq" "≥" "以上",
        "neq" "≠" "等しくない",
        "ll" "≪" "非常に小さい",
        "gg" "≫" "非常に大きい",
        "leqq" "≦" "以下（二重線）" "amssymb",
        "geqq" "≧" "以上（二重線）" "amssymb",
        "approx" "≈" "ほぼ等しい",
        "fallingdotseq" "≒" "ほぼ等しい（日本の形）" "amssymb",
        "simeq" "≃" "漸近的に等しい",
        "sim" "∼" "相似、分布に従う",
        "equiv" "≡" "合同、恒等的に等しい",
        "cong" "≅" "同型",
        "propto" "∝" "比例",
        "in" "∈" "属する",
        "notin" "∉" "属さない",
        "ni" "∋" "要素に持つ",
        "subset" "⊂" "部分集合",
        "supset" "⊃" "上位集合",
        "subseteq" "⊆" "部分集合か等しい",
        "supseteq" "⊇" "上位集合か等しい",
        "perp" "⊥" "垂直",
        "parallel" "∥" "平行",
        "mid" "∣" "割り切る、条件",
    }
    Arrow {
        "to" "→" "近づく、写す",
        "rightarrow" "→" "右矢印",
        "leftarrow" "←" "左矢印",
        "leftrightarrow" "↔" "左右の矢印",
        "uparrow" "↑" "上矢印",
        "downarrow" "↓" "下矢印",
        "Rightarrow" "⇒" "ならば",
        "Leftarrow" "⇐" "左の二重矢印",
        "Leftrightarrow" "⇔" "同値",
        "mapsto" "↦" "対応させる",
        "longrightarrow" "⟶" "長い右矢印",
        "rightleftharpoons" "⇌" "化学平衡",
    }
    Function {
        "sin" "sin" "サイン",
        "cos" "cos" "コサイン",
        "tan" "tan" "タンジェント",
        "arcsin" "arcsin" "アークサイン",
        "arccos" "arccos" "アークコサイン",
        "arctan" "arctan" "アークタンジェント",
        "sinh" "sinh" "ハイパボリックサイン",
        "cosh" "cosh" "ハイパボリックコサイン",
        "tanh" "tanh" "ハイパボリックタンジェント",
        "log" "log" "対数",
        "ln" "ln" "自然対数",
        "exp" "exp" "指数関数",
        "max" "max" "最大値",
        "min" "min" "最小値",
        "sup" "sup" "上限",
        "inf" "inf" "下限",
        "det" "det" "行列式",
        "dim" "dim" "次元",
        "ker" "ker" "核",
        "gcd" "gcd" "最大公約数",
        "arg" "arg" "偏角",
        "deg" "deg" "次数",
        "Pr" "Pr" "確率",
    }
}

/// 同じ意味の、別の名前。読むときと、画面に出すときに使う。
const ALIASES: &[(&str, &str)] = &[
    ("le", "leq"),
    ("ge", "geq"),
    ("ne", "neq"),
    ("land", "wedge"),
    ("lor", "vee"),
    ("lnot", "neg"),
    ("gets", "leftarrow"),
    ("dots", "ldots"),
    ("dotsc", "ldots"),
    ("dotsb", "cdots"),
    ("iff", "Leftrightarrow"),
    ("implies", "Rightarrow"),
];

pub fn find(command: &str) -> Option<&'static Symbol> {
    let alias = ALIASES.iter().find(|(name, _)| *name == command);
    let command = alias.map_or(command, |(_, known)| known);
    SYMBOLS.iter().find(|symbol| symbol.command == command)
}

/// `package` の中身を、ほかのパッケージがもう読み込んでいるか。
pub fn is_loaded(packages: &std::collections::BTreeSet<String>, package: &str) -> bool {
    let by: &[&str] = match package {
        "" => return true,
        "amsmath" => &["mathtools", "empheq"],
        "amsfonts" => &["amssymb"],
        "graphicx" => &["tikz", "pgfplots"],
        "url" => &["hyperref"],
        "xcolor" => &["tikz", "pgfplots", "tcolorbox"],
        "tikz" => &["pgfplots", "circuitikz"],
        _ => &[],
    };
    std::iter::once(&package).chain(by).any(|name| packages.contains(*name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_unique_and_labelled() {
        let mut names: Vec<_> = SYMBOLS.iter().map(|symbol| symbol.command).collect();
        names.sort_unstable();
        let count = names.len();
        names.dedup();
        assert_eq!(names.len(), count);
        assert!(SYMBOLS.iter().all(|symbol| !symbol.sign.is_empty() && !symbol.label.is_ascii()));
        assert_eq!(find("le").map(|symbol| symbol.command), Some("leq"));
        assert_eq!(find("section"), None);
    }
}
