"""アイコン（crates/app/assets/icon.ico）を描く。

使い方: python scripts/icon.py [確認用の一覧.png]
連続曲率の角の板に、3行の文と入力の位置を置く。小さいほど線を太くする。
"""

import sys
from pathlib import Path

import numpy as np
from PIL import Image

SIZES = (16, 20, 24, 32, 40, 48, 64, 128, 256)
PLATE = np.array([0, 92, 200.0])
# 線の両端（板の幅を 1 とする）。上から3行の文、最後が縦の入力位置。
LINES = [
    ((0.25, 0.30), (0.75, 0.30)),
    ((0.25, 0.50), (0.75, 0.50)),
    ((0.25, 0.70), (0.46, 0.70)),
]
CARET = ((0.63, 0.625), (0.63, 0.775))


def distance(x: np.ndarray, y: np.ndarray, line) -> np.ndarray:
    """線分までの距離の2乗。"""
    (ax, ay), (bx, by) = line
    length = (bx - ax) ** 2 + (by - ay) ** 2
    t = np.clip(((x - ax) * (bx - ax) + (y - ay) * (by - ay)) / length, 0, 1)
    return (x - ax - t * (bx - ax)) ** 2 + (y - ay - t * (by - ay)) ** 2


def draw(size: int) -> Image.Image:
    scale = 8 if size <= 64 else 4
    n = size * scale
    axis = (np.arange(n) + 0.5) / n
    x, y = np.meshgrid(axis, axis)
    margin = 0.0 if size <= 24 else 0.03
    half = 0.5 - margin
    plate = (np.abs((x - 0.5) / half) ** 5 + np.abs((y - 0.5) / half) ** 5) <= 1
    width = float(np.interp(size, [16, 32, 64], [0.105, 0.085, 0.075]))
    near = np.min([distance(x, y, line) for line in (*LINES, CARET)], axis=0)
    color = np.where((near <= (width / 2) ** 2)[..., None], [255, 255, 255.0], PLATE)

    # 縁がくすまないよう、透明度を掛けてから縮める。
    alpha = plate[..., None].astype(float)
    pixels = np.concatenate([color * alpha, alpha], 2)
    pixels = pixels.reshape(size, scale, size, scale, 4).mean((1, 3))
    rgb = pixels[..., :3] / np.maximum(pixels[..., 3:], 1e-6)
    out = np.concatenate([rgb, pixels[..., 3:] * 255], 2)
    return Image.fromarray(out.round().clip(0, 255).astype(np.uint8), "RGBA")


images = [draw(size) for size in SIZES]
target = Path(__file__).resolve().parent.parent / "crates/app/assets/icon.ico"
images[-1].save(target, sizes=[(size, size) for size in SIZES], append_images=images[:-1])
if len(sys.argv) > 1:
    sheet = Image.new("RGB", (900, 560), (243, 243, 245))
    sheet.paste((28, 28, 30), (0, 280, 900, 560))
    for row in range(2):
        left = 12
        for image in reversed(images):
            sheet.paste(image, (left, row * 280 + 12), image)
            left += image.width + 12
    for column, image in enumerate(images[:4]):  # 小さいものの拡大
        big = image.resize((112, 112), Image.Resampling.NEAREST)
        for row in range(2):
            sheet.paste(big, (290 + column * 126, row * 280 + 156), big)
    sheet.save(sys.argv[1])
