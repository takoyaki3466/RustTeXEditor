"""exe に含まれる依存の一覧とライセンス本文を THIRD-PARTY.md にまとめる。

使い方: python scripts/licenses.py   （依存を変えたら実行し直す）
"""

import json
import subprocess
import sys
from collections import defaultdict
from pathlib import Path

root = Path(__file__).resolve().parent.parent
metadata = json.loads(
    subprocess.run(
        ["cargo", "metadata", "--format-version", "1", "--locked",
         "--filter-platform", "x86_64-pc-windows-msvc"],
        cwd=root, capture_output=True, check=True,
    ).stdout
)
nodes = {node["id"]: node for node in metadata["resolve"]["nodes"]}
packages = {package["id"]: package for package in metadata["packages"]}

# テストやビルドだけに使うものを除き、exe に入るものをたどる。
used, waiting = set(), list(metadata["workspace_members"])
while waiting:
    current = waiting.pop()
    if current in used:
        continue
    used.add(current)
    for dependency in nodes[current]["deps"]:
        if any(kind["kind"] is None for kind in dependency["dep_kinds"]):
            waiting.append(dependency["pkg"])
used -= set(metadata["workspace_members"])

texts: dict[str, list[str]] = defaultdict(list)
rows, missing = [], []
for package in sorted((packages[i] for i in used), key=lambda p: (p["name"], p["version"])):
    label = f"{package['name']} {package['version']}"
    rows.append(f"| {package['name']} | {package['version']} | {package['license']} |")
    folder = Path(package["manifest_path"]).parent
    files = sorted(
        path for path in folder.iterdir()
        if path.is_file() and path.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE"))
    )
    if not files:
        missing.append(f"{label}（{package['license']}）")
    for path in files:
        body = path.read_text(encoding="utf-8", errors="replace").replace("\r\n", "\n").strip()
        texts[body].append(label)

parts = [
    "# 第三者のソフトウェア\n",
    "`RustTexEditor.exe` と `texed.exe` に含まれるものの一覧です。`scripts/licenses.py` が生成します。\n",
    "`vendor/` の gpui と gpui_renderer_d3d11 は、変更を加えたものです（`vendor/README.md`）。\n",
    "| 名前 | 版 | ライセンス |\n|---|---|---|",
    "\n".join(rows) + "\n",
]
if missing:
    parts.append("本文のファイルが配布物に含まれないもの：" + "、".join(missing) + "\n")
parts.append("## ライセンス本文\n")
for body, names in sorted(texts.items(), key=lambda item: item[1]):
    parts.append(f"### {'、'.join(dict.fromkeys(names))}\n\n~~~text\n{body}\n~~~\n")
(root / "THIRD-PARTY.md").write_text("\n".join(parts), encoding="utf-8", newline="\n")
print(f"{len(rows)} 個、本文 {len(texts)} 種類、本文なし {len(missing)} 個")
unknown = [p["name"] for p in (packages[i] for i in used) if not p["license"]]
sys.exit(f"ライセンス不明: {unknown}" if unknown else 0)
