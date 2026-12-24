"""直し方の図解（GIF）を作る。

使い方: python scripts/diagrams.py [一覧.png]
書体は、どれも SIL Open Font License で配られているもの（BIZ UDゴシック、Noto Sans JP、Noto Serif JP）。
"""

import re
import sys
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

OUT = Path(__file__).parent.parent / "crates/app/assets/diagrams"
FONTS = Path("C:/Windows/Fonts")
S = 2  # 画面の2倍の細かさで描く
W, H = 340, 172
LINE = 21
STEP = 40  # 動いている間の、1コマの長さ（ミリ秒）


def font(name: str, size: float, weight: int | None = None):
    made = ImageFont.truetype(str(FONTS / name), round(size * S))
    if weight:
        made.set_variation_by_axes([weight])
    return made


CODE = font("BIZ-UDGothicR.ttc", 14)
LABEL = font("NotoSansJP-VF.ttf", 11, 500)
BODY = font("NotoSerifJP-VF.ttf", 15, 400)
BOLD = font("NotoSerifJP-VF.ttf", 15, 800)
SMALL = font("NotoSerifJP-VF.ttf", 10, 400)

LIGHT = dict(back=(245, 245, 247), text=(29, 29, 31), sub=(102, 102, 109), command=(11, 87, 168),
             bad=(255, 214, 211), good=(204, 226, 250), paper=(255, 255, 255), ink=(29, 29, 31),
             edge=(224, 224, 229), accent=(0, 104, 214))
DARK = dict(back=(48, 48, 53), text=(245, 245, 247), sub=(171, 171, 180), command=(127, 184, 255),
            bad=(112, 52, 52), good=(34, 78, 128), paper=(250, 250, 250), ink=(29, 29, 31),
            edge=(48, 48, 53), accent=(31, 122, 224))

# 行ごとの記述。組は（誤り、正しい形）。最後は、組んだ結果の名前。
SCENES = {
    "command": ([[("\\textbff", "\\textbf"), "{重要}です"]], "bold"),
    "brace": ([["\\textbf{重要", ("", "}"), "です"]], "bold"),
    "environment": ([["\\begin{center}"], ["  中央の文"], ["\\end{", ("quote", "center"), "}"]],
                    "center"),
    "math": ([["面積は", ("x^2", "$x^2$"), "です"]], "math"),
    "special": ([["100", ("%", "\\%"), " と A ", ("&", "\\&"), " B"]], "special"),
    "file": ([["\\includegraphics"], ["  {", ("grpah", "graph"), ".png}"]], "picture"),
    "package": ([["\\usepackage{", ("graphix", "graphicx"), "}"],
                 ["\\includegraphics{graph.png}"]], "picture"),
    "reference": ([["\\label{fig:result}"], ["図\\ref{fig:", ("resalt", "result"), "}を見る"]],
                  "reference"),
    "citation": ([["示した\\cite{", ("yamada", "sato"), "}"], ["\\bibitem{sato} 佐藤，…"]],
                 "citation"),
    "label": ([["\\label{fig:a}"], ["\\label{fig:", ("a", "b"), "}"]], "label"),
    "columns": ([["\\begin{tabular}{", ("ll", "lll"), "}"], ["  a & b & c"], ["\\end{tabular}"]],
                "table"),
    "overfull": ([["\\includegraphics"], ["  [width=", ("20cm", "\\linewidth"), "]"],
                  ["  {graph.png}"]], "wide"),
}


def mix(a, b, part):
    return tuple(round(x + (y - x) * part) for x, y in zip(a, b))


def ease(part: float) -> float:
    return 1 - (1 - part) ** 4


def width(text: str) -> float:
    return CODE.getlength(text)


def write(draw, x, y, text, colors, under, part=1.0):
    """記述を1つ描く。この書体の「\\」は ¥ に見えるので、線で描く。"""
    for piece in re.findall(r"\\[A-Za-z]+|\\.|[^\\]+", text):
        color = colors["command"] if re.match(r"\\[A-Za-z]", piece) else colors["text"]
        color = mix(under, color, part)
        if piece[0] == "\\":
            cell = width("a")
            draw.line([(x + cell * .16, y + 2.4 * S), (x + cell * .84, y + 14 * S)], fill=color,
                      width=round(1.3 * S))
            x, piece = x + cell, piece[1:]
        draw.text((x, y), piece, font=CODE, fill=color)
        x += width(piece)


def picture(draw, x, y, w, h, colors):
    draw.rounded_rectangle([x, y, x + w, y + h], 3 * S, fill=(226, 236, 248))
    points = [(.12, .75), (.34, .45), (.55, .6), (.86, .2)]
    draw.line([(x + w * a, y + h * b) for a, b in points], fill=colors["accent"], width=2 * S,
              joint="curve")


def result(draw, kind, top, colors):
    """組んだ結果。紙の上に描く。"""
    ink = colors["ink"]
    left, y = 32 * S, top + 13 * S

    def text(x, value, face=BODY, dy=0.0):
        draw.text((x, y + dy * S), value, font=face, fill=ink)
        return x + face.getlength(value)

    if kind == "bold":
        text(text(left, "重要", BOLD), "です")
    elif kind == "center":
        text((W * S - BODY.getlength("中央の文")) / 2, "中央の文")
    elif kind == "math":
        x = text(left, "面積は ")
        text(text(text(x, "x"), "2", SMALL, -1), " です")
    elif kind == "special":
        text(left, "100% と A & B")
    elif kind == "picture":
        picture(draw, (W / 2 - 40) * S, top + 9 * S, 80 * S, 40 * S, colors)
    elif kind == "reference":
        text(left, "図1を見る")
    elif kind == "citation":
        text(left, "示した [1]")
    elif kind == "label":
        text(text(left, "図1") + 28 * S, "図2")
    elif kind == "table":
        for at in (0, 26):
            draw.line([(110 * S, y + at * S), (230 * S, y + at * S)], fill=ink, width=S)
        for number, value in enumerate("abc"):
            text((124 + 42 * number) * S, value, BODY, 1)
    elif kind == "wide":
        picture(draw, 32 * S, top + 9 * S, (W - 64) * S, 40 * S, colors)


def frame(lines, kind, colors, mark, fixed, sheet) -> Image.Image:
    """mark: 直す場所の印、fixed: 直した度合い、sheet: 結果の出かた。どれも 0〜1。"""
    image = Image.new("RGB", (W * S, H * S), colors["back"])
    draw = ImageDraw.Draw(image)
    label = "結果" if sheet > .5 else "直した記述" if fixed > .5 else \
        "直す場所" if mark > .5 else "誤った記述"
    draw.text((16 * S, 10 * S), label, font=LABEL, fill=colors["sub"])
    tint = mix(colors["back"], mix(colors["bad"], colors["good"], fixed), mark)
    texts: list[tuple] = []  # 印が隣の文字にかからないように、文字は後で描く
    for number, line in enumerate(lines):
        x, y = 16.0 * S, (34 + LINE * number) * S
        for piece in line:
            if isinstance(piece, str):
                texts.append((x, y, piece, colors, colors["back"]))
                x += width(piece)
                continue
            old, new = piece
            # 足りないものは、入る場所に細い印を出す。
            before, after = max(width(old), 5 * S), width(new)
            wide = before + (after - before) * fixed
            if not old:
                wide *= max(mark, fixed)
            draw.rounded_rectangle([x - 2 * S, y - 2 * S, x + wide + 2 * S, y + 17 * S], 4 * S,
                                   fill=tint)
            if fixed < .5 and old:
                texts.append((x, y, old, colors, tint, 1 - fixed * 2))
            elif fixed >= .5:
                texts.append((x, y, new, colors, tint, fixed * 2 - 1))
            x += wide
    for text in texts:
        write(draw, *text)
    if sheet > 0:
        top = round((H - 60 * sheet) * S)
        draw.rounded_rectangle([18 * S, top, (W - 18) * S, (H + 20) * S], 8 * S,
                               fill=colors["paper"], outline=colors["edge"], width=S)
        result(draw, kind, top, colors)
    return image


def scene(lines, kind, colors):
    frames, times = [], []

    def add(time, mark, fixed, sheet):
        frames.append(frame(lines, kind, colors, mark, fixed, sheet))
        times.append(time)

    def move(count, hold, pose):
        for at in range(1, count + 1):
            add(hold if at == count else STEP, *pose(ease(at / count)))

    add(1000, 0, 0, 0)
    move(5, 900, lambda t: (t, 0, 0))
    move(9, 900, lambda t: (1, t, 0))
    move(9, 600, lambda t: (1, 1, t))
    return frames, times


def main() -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    total, last = 0, []
    for name, (lines, kind) in SCENES.items():
        for mode, colors in (("light", LIGHT), ("dark", DARK)):
            frames, times = scene(lines, kind, colors)
            # すべてのコマで同じ色の表を使い、ちらつきを防ぐ。
            sheet = Image.new("RGB", (W * S, H * S * 4))
            for at, index in enumerate((0, 5, 14, len(frames) - 1)):
                sheet.paste(frames[index], (0, H * S * at))
            palette = sheet.quantize(64, dither=Image.Dither.NONE)
            small = [f.quantize(palette=palette, dither=Image.Dither.NONE) for f in frames]
            path = OUT / f"{name}-{mode}.gif"
            small[0].save(path, save_all=True, append_images=small[1:], duration=times, loop=1,
                          optimize=False)
            total += path.stat().st_size
            last += [frames[5], frames[-1]]
    print(f"{len(SCENES) * 2} 個、{total / 1024:.0f} KB")
    if len(sys.argv) > 1:
        table = Image.new("RGB", (W * 4 + 30, (H + 10) * len(SCENES)), (128, 128, 128))
        for at, image in enumerate(last):
            place = (at % 4 * (W + 10), at // 4 * (H + 10))
            table.paste(image.resize((W, H), Image.Resampling.LANCZOS), place)
        table.save(sys.argv[1])


if __name__ == "__main__":
    main()
