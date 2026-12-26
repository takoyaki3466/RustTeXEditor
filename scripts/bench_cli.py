"""同じ5つの作業を、.tex の直接編集と texed で比べる。

使い方: python scripts/bench_cli.py [節の数] [exe]   （先に cargo build --release -p texed）
時間は手元の処理だけ（エージェントの考える時間は含まない）。トークンは手元で正確に数えられないので、
入出力の文字数で代える。1回の往復は、道具の呼び出し1つと、その結果。

直接編集は次のとおりに数える。どちらも、最後の書き換えは「前の文字」と「後の文字」を渡す形。
  範囲：grep で場所を探す → その範囲だけを読む → 書き換える
  全文：全文を読む → 書き換える
texed は、作業の場所を知らない所から始め、反映（commit）まで終える。
"""

import json
import os
import re
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

root = Path(__file__).resolve().parent.parent
sections = int(sys.argv[1]) if len(sys.argv) > 1 else 12
exe = Path(sys.argv[2]) if len(sys.argv) > 2 else root / "target/release/texed.exe"
if not exe.exists():
    sys.exit("先に cargo build --release -p texed を実行してください")


def document() -> str:
    parts = ["\\documentclass{ltjsarticle}\n\\usepackage{graphicx}\n\\usepackage{booktabs}\n\\begin{document}\n"]
    for n in range(1, sections + 1):
        rows = "".join(f"    条件{n}-{r} & {r}00 & 0.{r}{n:02} & 0.{r}{n + 1:02}\\\\\n" for r in range(1, 7))
        parts.append(
            f"\\section{{実験{n}}}\\label{{sec:e{n}}}\n"
            f"実験{n}では，入力の枚数を変えて正解率を測った．条件は表\\ref{{tab:t{n}}}のとおりで，"
            "ほかの設定はすべて同じにした．測定は同じ計算機で3回ずつ行い，中央の値を使った．\n\n"
            f"実験{n}の結果，枚数が増えるほど正解率は上がり，最後の条件で0.{n + 10}に達した．"
            "ただし，後半の伸びは小さく，枚数だけでは説明できない．\n\n"
            f"\\begin{{table}}[htbp]\n  \\caption{{実験{n}の結果}}\\label{{tab:t{n}}}\n  \\centering\n"
            "  \\begin{tabular}{lrrr}\\toprule\n    条件 & 枚数 & 1回目 & 2回目\\\\\\midrule\n"
            f"{rows}    \\bottomrule\n  \\end{{tabular}}\n\\end{{table}}\n\n"
            "この違いは，画像の明るさのばらつきによると考えられる．次の実験で確かめる．\n\n"
        )
    return "".join(parts) + "\\end{document}\n"


class Meter:
    """往復の数と、渡した文字・返った文字を数える。"""

    def __init__(self, folder: Path):
        self.folder, self.trips, self.sent, self.got = folder, 0, 0, 0
        self.main = folder / "main.tex"
        self.start = time.perf_counter()
        self.time = 0.0

    def call(self, sent: str, got: str) -> str:
        self.trips, self.sent, self.got = self.trips + 1, self.sent + len(sent), self.got + len(got)
        self.time = time.perf_counter() - self.start
        return got

    # ---- 直接編集 ----

    def grep(self, pattern: str) -> str:
        lines = self.main.read_text("utf-8").split("\n")
        found = [f"{n}:{line}" for n, line in enumerate(lines, 1) if re.search(pattern, line)]
        return self.call(f"grep -nE '{pattern}' main.tex", "\n".join(found))

    def read(self, start: int = 1, count: int | None = None) -> str:
        lines = self.main.read_text("utf-8").rstrip("\n").split("\n")
        lines = lines[start - 1 : None if count is None else start - 1 + count]
        where = "" if count is None else f" {start} {count}"
        return self.call(f"read main.tex{where}", "\n".join(f"{n}\t{line}" for n, line in enumerate(lines, start)))

    def replace(self, edits: list[tuple[str, str]]) -> None:
        """1回の呼び出しで、いくつかの置き換えをまとめて渡す。"""
        text = self.main.read_text("utf-8")
        for old, new in edits:
            assert text.count(old) == 1, old
            text = text.replace(old, new)
        self.main.write_text(text, "utf-8", newline="")
        self.call("edit main.tex" + "".join(old + new for old, new in edits), "ok")

    # ---- texed ----

    def run(self, command: list[str], ops: list[dict] | dict | None = None) -> str:
        text = json.dumps(ops, ensure_ascii=False, separators=(",", ":")) if ops else ""
        done = subprocess.run([exe, *command], cwd=self.folder, input=text.encode(), capture_output=True)
        if done.returncode:
            sys.exit(f"{command} {done.stdout.decode()}{done.stderr.decode()}")
        return self.call("texed " + " ".join(command) + text, done.stdout.decode())

    def apply(self, ops: list[dict]) -> None:
        self.run(["do", "--commit"], ops=ops if len(ops) > 1 else ops[0])


n = sections // 2
OLD, NEW = f"0.{n + 10}に達した", f"0.{n + 11}に達した"
CELLS = {f"{column}{row}": f"0.{row}{i}5" for row in range(2, 7) for i, column in enumerate("CD")}
ROW = lambda r: f"    条件{n}-{r} & {r}00 & 0.{r}{n:02} & 0.{r}{n + 1:02}\\\\"
NEW_ROW = lambda r: f"    条件{n}-{r} & {r}00 & {CELLS[f'C{r + 1}']} & {CELLS[f'D{r + 1}']}\\\\"
SECTION = "追加の実験"
BODY = "明るさをそろえた画像で，同じ測定を行った．結果は前の実験と同じ傾向だった．"
FIGURE = ("\\begin{figure}[htbp]\n  \\centering\n  \\includegraphics[width=0.8\\linewidth]{img/a.png}\n"
          "  \\caption{測定の様子}\\label{fig:a}\n\\end{figure}\n\n")
NEXT = f"\\section{{実験{n + 1}}}\\label{{sec:e{n + 1}}}\n"
PLACE = f"実験{n}の結果，"
TITLE = f"実験{n}の結果}}"
TEN = [(f"実験{k}では，入力の枚数", f"実験{k}では，学習用の枚数") for k in range(1, 11)]


def ranged(find: str, before: int, count: int, edits):
    def work(m: Meter) -> None:
        line = int(m.grep(re.escape(find)).split(":")[0])
        m.read(line - before, count)
        m.replace(edits)
    return work


def full(edits):
    def work(m: Meter) -> None:
        m.read()
        m.replace(edits)
    return work


def found(find: str, make, command: str = "map"):
    """文字から ID を探し、操作を1回で反映する。"""
    def work(m: Meter) -> None:
        shown = m.run([command, "--find", find])
        m.apply(make(re.findall(r"^p (\S+)", shown, re.M)))
    return work


row_edits = [("\n".join(map(ROW, range(1, 6))), "\n".join(map(NEW_ROW, range(1, 6))))]
section_edits = [(NEXT, f"\\section{{{SECTION}}}\\label{{sec:x}}\n{BODY}\n\n{NEXT}")]
figure_edits = [(PLACE, FIGURE + PLACE)]
TASKS = [
    ("段落の修正", ranged(OLD, 0, 1, [(OLD, NEW)]), full([(OLD, NEW)]),
     found(OLD, lambda ids: [{"op": "sub", "id": ids[0], "from": OLD, "to": NEW}])),
    ("節の追加", ranged(NEXT.strip(), 2, 3, section_edits), full(section_edits),
     found(f"実験{n}}}\\label", lambda _: [
         {"op": "head", "at": f"after:sec:e{n}", "title": SECTION, "level": 1, "label": "sec:x"},
         {"op": "text", "at": "in:sec:x", "text": BODY}])),
    ("図の追加", ranged(PLACE, 1, 2, figure_edits), full(figure_edits),
     found(PLACE, lambda ids: [{"op": "fig", "at": f"before:{ids[0]}", "file": "img/a.png",
                                "caption": "測定の様子", "label": "fig:a", "width": 80}])),
    ("表のセル10個", ranged(TITLE, 1, 14, row_edits), full(row_edits),
     found(TITLE, lambda _: [{"op": "table", "id": f"tab:t{n}", "set": CELLS}], "show")),
    ("まとめて10件", ranged("では，入力の枚数", 0, 1, TEN), full(TEN),
     found("では，入力の枚数", lambda ids: [
         {"op": "sub", "id": id, "from": "入力", "to": "学習用"} for id in ids[:10]])),
]

PNG = bytes.fromhex("89504e470d0a1a0a0000000d49484452000000010000000108020000009077"
                    "53de0000000c4944415408d763f8cfc0000003010100c9fe92ef0000000049454e44ae426082")
source = document()


def measure(work) -> Meter:
    with tempfile.TemporaryDirectory() as name:
        folder = Path(name)
        (folder / "img").mkdir()
        (folder / "img/a.png").write_bytes(PNG)
        (folder / "main.tex").write_text(source, "utf-8", newline="")
        meter = Meter(folder)
        work(meter)
        assert meter.main.read_text("utf-8") != source, "何も変わっていない"
        return meter


def speed(count: int = 21) -> None:
    """約5,000行の文書で、起動から終了までの時間。`help` は文書を開かないので、起動だけの時間。"""
    global sections
    kept, sections = sections, 5000 // (source.count("\n") // sections)
    long, sections = document(), kept
    with tempfile.TemporaryDirectory() as name:
        folder = Path(name)
        (folder / "main.tex").write_text(long, "utf-8", newline="")
        op = json.dumps({"op": "sub", "id": "tab:t5", "from": "実験5の結果", "to": "実験5 の結果"}).encode()
        for command in (["help"], ["map"], ["do"], ["do", "--commit"]):
            times = []
            for _ in range(count):
                subprocess.run([exe, "reset"], cwd=folder, capture_output=True, check=True)
                (folder / "main.tex").write_text(long, "utf-8", newline="")
                start = time.perf_counter()
                subprocess.run([exe, *command], cwd=folder, input=op, capture_output=True, check=True)
                times.append((time.perf_counter() - start) * 1000)
            lines = long.count("\n")
            print(f"{lines} 行の文書の {' '.join(command)}：中央値 {statistics.median(times):.0f} ms（最大 {max(times):.0f} ms）")


if __name__ == "__main__":
    # 普段の設定とテンプレートに左右されないようにする。
    os.environ["TEXEDITOR_DATA"] = str(Path(tempfile.gettempdir()) / "texed-bench")
    lines = source.count("\n")
    print(f"{lines} 行・{len(source)} 字の文書")
    print("| 作業 | 方法 | 往復 | 渡した字 | 返った字 | 合計 | 時間 |\n|---|---|---|---|---|---|---|")
    worse = []
    for name, *works in TASKS:
        found = []
        for method, work in zip(("範囲", "全文", "texed"), works):
            m = measure(work)
            found.append((m.trips, m.sent + m.got))
            print(f"| {name} | {method} | {m.trips} | {m.sent} | {m.got} | {m.sent + m.got} | {m.time * 1000:.0f} ms |")
        for method, other in zip(("範囲", "全文"), found):
            for what, mine, its in zip(("往復", "字数"), found[2], other):
                if mine > its:
                    worse.append(f"{name}：{what}が{method}より多い（{mine} > {its}）")
    print("\n".join(worse) or "すべての作業で、往復も字数も、どちらの直接編集よりも多くない")
    speed()
