"""手元の配布物から、同梱する5つの規則パッケージを作り直す。

原本そのものは書かない（SHA-256 だけを記録する）。
使い方: python -I scripts/templates.py <2年実験を展開したフォルダ> <実験IIIを展開したフォルダ>
"""

import hashlib
import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent / "templates"
TIME = 1798000000

FLOATS = """
[[rule]]
id = "place-near"
description = "近くに置く"
action = "place_float"
method = "near"
option = "htbp"
basis = "confirmed"
status = "verified"
source = "LaTeX の標準"

[[rule]]
id = "place-barrier"
description = "後の節へ流さない"
action = "place_float"
method = "barrier"
package = "placeins"
basis = "confirmed"
status = "verified"
source = "placeins の説明書"

[[rule]]
id = "place-fixed"
description = "この位置に固定する"
action = "place_float"
method = "fixed"
option = "H"
package = "float"
basis = "confirmed"
status = "verified"
source = "float の説明書"
"""


def rule(id, description, action, fields="", *, basis="confirmed", source="", required=False,
         apply="preview_required", tests=()):
    lines = ["[[rule]]", f"id = {q(id)}", f"description = {q(description)}", f'action = "{action}"']
    lines += [line for line in fields.strip().splitlines()]
    lines += [f'apply = "{apply}"', f'basis = "{basis}"', 'status = "verified"']
    if required:
        lines.append("required = true")
    lines.append(f"source = {q(source)}")
    if tests:
        lines.append(f"tests = {json.dumps(list(tests))}")
    return "\n".join(lines) + "\n"


def q(text):
    return json.dumps(text, ensure_ascii=False)


def case(id, source, expect=None, to=None, result=None):
    lines = ["[[case]]", f"id = {q(id)}"]
    if to:
        lines += ['kind = "convert"', f"to = {q(to)}", f"source = '''{source}'''", f"result = '''{result}'''"]
    else:
        lines += ['kind = "diagnose"', f"source = '''\n{source}'''", f"expect = {json.dumps(expect)}"]
    return "\n".join(lines) + "\n"


def write(id, manifest, rules, cases, guide, originals, sources):
    folder = ROOT / id / "1"
    (folder / "rules").mkdir(parents=True, exist_ok=True)
    (folder / "tests").mkdir(exist_ok=True)
    put = lambda name, text: (folder / name).write_text(text, encoding="utf-8", newline="\n")
    put("manifest.toml", manifest)
    for name, text in rules.items():
        put(f"rules/{name}.toml", text)
    put("tests/cases.toml", "\n".join(cases))
    put("conversion-guide.md", guide)
    lines = [f"created = {TIME}", 'method = "manual"', f"sources = {json.dumps(sources, ensure_ascii=False)}",
             "unreadable = []", "", "[original]"]
    for base in [originals]:
        for path in sorted(p for p in base.rglob("*") if p.is_file()):
            name = path.relative_to(base).as_posix()
            if any(part.startswith(".") for part in name.split("/")) or name.endswith((".pdf", ".PDF")):
                continue
            lines.append(f"{q(name)} = {q(hashlib.sha256(path.read_bytes()).hexdigest())}")
    lines += ["", "[[history]]", f"time = {TIME}", 'what = "作成"']
    put("provenance.toml", "\n".join(lines) + "\n")


def manifest(id, name, description, usage, roots, rules, programs, *, driver="", extends="",
             packages=(), needs=(), shell=""):
    text = f'schema = 1\nid = "{id}"\nname = {q(name)}\nversion = "1"\n'
    text += f"description = {q(description)}\nusage = {q(usage)}\n"
    text += f"roots = {json.dumps(roots)}\nrules = {json.dumps(['rules/' + r + '.toml' for r in rules])}\n"
    if extends:
        text += f'extends = "{extends}"\n'
    text += f"\n[engine]\nprograms = {json.dumps(programs)}\n"
    if driver:
        text += f'driver = "{driver}"\n'
    if shell:
        text += f"shell_escape = {q(shell)}\n"
    text += f"max_runs = 4\n\n[requires]\npackages = {json.dumps(list(packages))}\nprograms = {json.dumps(list(needs))}\n"
    return text


def find(base, name, *, without=()):
    """`name` を含むフォルダ。フォルダ名の濁点の表し方が zip によって違うため、ファイル名で探す。"""
    found = [p.parent for p in base.rglob(name) if not any(w in str(p) for w in (*without, ".texeditor"))]
    return sorted(found, key=str)


def main():
    second, third = Path(sys.argv[1]), Path(sys.argv[2])

    # ---- 2年実験（pLaTeX） ----
    head = "\\documentclass[a4paper]{jarticle}\n\\begin{document}\n"
    tail = "\n\\end{document}\n"
    comma = rule("punctuation", "句読点は「，．」にそろえる", "punctuation", 'style = "comma"',
                 basis="inferred", source="原本の文例がすべて「，．」で書かれている",
                 tests=["comma-ok", "comma-mixed", "comma-convert"])
    comma_cases = lambda head: [
        case("comma-ok", head + "目的を書く．まず，次に．" + tail, []),
        case("comma-mixed", head + "目的を書く。" + tail, ["punctuation"]),
        case("comma-convert", "目的、結果。\\verb|、| $a、b$ % 、。\n", to="comma",
             result="目的，結果．\\verb|、| $a、b$ % 、。\n"),
    ]
    region = lambda source: rule(
        "fixed-margins", "余白の設定は変えない", "protect_region",
        'from = "以下は変更しないこと"\nto = "%%%%%%%%%%%%%%%%%%%%%%%%%%%%"',
        source=source, required=True)
    listing = rule("code", "コードは listings で載せる", "code",
                   'backends = ["listings"]\nexternal = true\npage_break = true',
                   basis="inferred", source="原本にコードの載せ方の指定がないため、標準の方法を使う")
    url = rule("url", "URL は \\url で書く", "url", 'command = "url"\npackage = "url"',
               basis="inferred", source="原本に指定がないため、標準の方法を使う")
    single = find(second, "format10.tex")
    plain = [p for p in single if "nderline" not in str(p)][0]
    lined = [p for p in single if "nderline" in str(p)][0]
    split = [p for p in find(second, "format_1.tex") if "nderline" not in str(p)][0]
    guide = """# {name}

## 構造

{structure}

## 書き方の決まり

確認できたこと（原本の注釈による）：

- 「以下は変更しないこと」の下の余白の設定は変えない。
- 節の番号（`\\thesection` など）は、実験ごとに書き換える。

推定したこと：

- 句読点は「，．」（原本の文例がすべてこの形）。

## PDF の作り方

確認済み（TeX Live 2026、2026-12-24）：`platex` のあと `dvipdfmx`。文字コードは Shift_JIS、改行は CRLF のまま保存する。

## 未確認のこと

- 図の題の位置。原本に図の例がない。
"""
    sources = ["2nen-jikken.zip"]
    write("jikken2", manifest(
        "jikken2", "2年実験", "jarticle で書く実験レポート。1つのファイルに2つのレポートを書く。",
        "節の番号を実験に合わせて書き換えてから、本文を書く。", ["format10.tex"], ["structure", "style", "float"],
        ["platex", "uplatex"], driver="dvipdfmx", packages=["graphicx"]),
        {"structure": region("format10.tex 3行目") + "\n" + listing + "\n" + url, "style": comma, "float": FLOATS.lstrip()},
        comma_cases(head),
        guide.format(name="2年実験", structure="`format10.tex` に、2つの実験のレポートを続けて書く。"), plain, sources)
    write("jikken2-split", manifest(
        "jikken2-split", "2年実験（分割）", "本文を2つのファイルに分けて書く実験レポート。",
        "format_1.tex と format_2.tex に本文を書く。", ["format.tex"], [], ["platex", "uplatex"],
        driver="dvipdfmx", extends="jikken2@1", packages=["graphicx"]), {}, [],
        guide.format(name="2年実験（分割）", structure="`format.tex` が `format_1.tex` と `format_2.tex` を読み込む。規則は「2年実験」を引き継ぐ。"),
        split, sources)
    write("jikken2-underline", manifest(
        "jikken2-underline", "2年実験（下線）", "見出しに下線を付ける実験レポート。",
        "節の番号を実験に合わせて書き換えてから、本文を書く。", ["format10.tex"], [], ["platex", "uplatex"],
        driver="dvipdfmx", extends="jikken2@1", packages=["graphicx"]), {}, [],
        guide.format(name="2年実験（下線）", structure="`format10.tex` に続けて書く。見出しの形は、このファイルの中で定義している。規則は「2年実験」を引き継ぐ。"),
        lined, sources)

    # ---- 2年実験（Overleaf 版） ----
    overleaf = [p for p in find(second, "ceexp_style.sty")
                if "minted" in (p / "format_all.tex").read_text(encoding="utf-8")][0]
    head = "\\documentclass[a4paper,xelatex,ja=standard]{bxjsreport}\n\\begin{document}\n"
    references = "\n".join(
        rule(f"reference-{c}", d, "reference", f'command = "{c}"\nprefix = "{p}"', source="ceexp_style.sty")
        for c, p, d in [("fref", "", "図を参照する"), ("tref", "", "表を参照する"), ("eref", "", "式を参照する")])
    write("jikken2-overleaf", manifest(
        "jikken2-overleaf", "2年実験（Overleaf）", "bxjsreport で書く実験レポート。コードの色分けに minted を使う。",
        "exp_1.tex と exp_2.tex に本文を書く。節の番号は format_all.tex で書き換える。", ["format_all.tex"],
        ["structure", "style", "float"], ["xelatex"], packages=["minted", "subcaption", "lscape", "bxjscls"],
        needs=["latexminted"], shell="minted がコードの色分けに外部プログラムを使います"),
        {"structure": region("ceexp_style.sty 1行目") + "\n" + references + "\n" + rule(
            "code", "コードは minted で載せる", "code", 'backends = ["minted"]\nexternal = true\npage_break = true',
            source="exp_1.tex のコード貼り付け例") + "\n" + url,
         "style": comma, "float": FLOATS.lstrip()},
        comma_cases(head) + [case("reference-known", head + "\\fref{a}\\begin{figure}\\label{a}\\end{figure}" + tail, [])],
        """# 2年実験（Overleaf）

## 構造

`format_all.tex` が `exp_1.tex` と `exp_2.tex` を読み込む。見た目は `ceexp_style.sty` にある。

## 独自のコマンド

`\\fref`・`\\tref`・`\\eref` は、「図」「表」「式」を付けて参照する。

## 書き方の決まり

確認できたこと：`ceexp_style.sty` の「以下は変更しないこと」の下は変えない。図は自作する。

推定したこと：句読点は「，．」（原本の文例による）。

## PDF の作り方

確認済み（TeX Live 2026、2026-12-24）：

- `xelatex` に外部コマンドの実行を許可すると、PDF ができる。
- 付属の `latexmkrc` は `platex` を指定しているが、`platex` では「Option 'xelatex' used on wrong engine」で止まる。文書クラスの指定（`xelatex`）が正しい。
- `minted` は `latexminted` を動かすため、外部コマンドの実行が要る。Python が入っていないと動かない。

## 未確認のこと

- 題の位置の決まり。
""", overleaf, sources)

    # ---- 実験III ----
    report = find(third, "exp3report.sty")[0]
    head = "\\documentclass[a4paper,lualatex,ja=standard]{bxjsarticle}\n\\begin{document}\n"
    page = "執筆要領 5ページ"
    style = [
        rule("heading-depth", "見出しは三階層まで", "heading_depth", "level = 4", source="執筆要領 4ページ",
             required=True, tests=["depth-ok", "depth-bad"]),
        rule("punctuation", "句読点は「。、」か「．，」のどちらかにそろえる", "punctuation", source=page + " a)",
             required=True, tests=["punctuation-ok", "punctuation-mixed"]),
        rule("caption-figure", "図の題は図の下に置く", "caption_position", 'target = "figure"\nposition = "below"',
             source=page + " d)", required=True, tests=["figure-ok", "figure-bad"]),
        rule("caption-table", "表の題は表の上に置く", "caption_position", 'target = "table"\nposition = "above"',
             source=page + " d)", required=True, tests=["table-ok", "table-bad"]),
        rule("require-reference", "すべての図と表を本文で参照する", "require_reference",
             'targets = ["figure", "table"]', source=page + " e)", required=True, apply="suggest_only",
             tests=["figure-ok", "reference-bad"]),
        rule("code-frame", "コードなど、字が主体の図は枠で囲む", "code_frame", source=page + " h)",
             apply="suggest_only", tests=["frame-bad", "frame-ok"]),
    ]
    structure = "\n".join(
        [rule(f"reference-{c}", d, "reference", f'command = "{c}"', source="exp3report.sty")
         for c, d in [("fref", "図を参照する"), ("tref", "表を参照する"), ("eref", "式を参照する")]]
        + [rule("code", "コードは listings で載せる", "code",
                'backends = ["listings"]\nexternal = true\npage_break = true', source="report.tex の例"), url])
    image = "\\fref{f}\\begin{figure}%s\\end{figure}"
    table = "\\tref{t}\\begin{table}%s\\end{table}"
    tabular = "\\begin{tabular}{l}a\\end{tabular}"
    d = lambda body: head + body + tail
    write("jikken3", manifest(
        "jikken3", "実験III", "bxjsarticle と exp3report.sty で書く実験レポート。",
        "report.tex に本文を書く。", ["main.tex"], ["structure", "style", "float"], ["lualatex"],
        packages=["bxjscls", "booktabs", "enumitem", "listings"]),
        {"structure": structure, "style": "\n".join(style), "float": FLOATS.lstrip()},
        [case("depth-ok", d("\\subsubsection{a}"), []),
         case("depth-bad", d("\\paragraph{a}"), ["heading-depth"]),
         case("punctuation-ok", d("目的、結果。"), []),
         case("punctuation-mixed", d("目的、結果．"), ["punctuation"]),
         case("figure-ok", d(image % "\\includegraphics{a}\\caption{x}\\label{f}"), []),
         case("figure-bad", d(image % "\\caption{x}\\label{f}\\includegraphics{a}"), ["caption-figure"]),
         case("table-ok", d(table % ("\\caption{x}\\label{t}" + tabular)), []),
         case("table-bad", d(table % (tabular + "\\caption{x}\\label{t}")), ["caption-table"]),
         case("reference-bad", d("\\begin{figure}\\includegraphics{a}\\caption{x}\\label{f}\\end{figure}"), ["require-reference"]),
         case("frame-ok", d("\\lstinputlisting[frame=single]{a.py}"), []),
         case("frame-bad", d("\\lstinputlisting{a.py}"), ["code-frame"])],
        """# 実験III

## 構造

`main.tex` が `report.tex` を読み込む。見た目は `exp3report.sty` にある。

## 独自のコマンド

`\\fref`・`\\tref`・`\\eref` は、「図」「表」「式」を付けて参照する。

## 書き方の決まり

確認できたこと（執筆要領 4〜5ページ）：

- 見出しは三階層まで。
- 句読点は「。、」か「．，」のどちらかにそろえる。
- 図の題は下、表の題は上。すべての図と表を本文で参照する。
- コードなど字が主体の図は枠で囲む。`exp3report.sty` の設定で、listings には枠が付く。

## PDF の作り方

確認済み（TeX Live 2026、2026-12-24）：`lualatex`。初回はフォントの一覧を作るため30秒ほどかかる。

## 未確認のこと

- 執筆要領のうち、内容や提出のしかたの決まりは検査しない。
""", report, ["jikken3.zip"])


main()
