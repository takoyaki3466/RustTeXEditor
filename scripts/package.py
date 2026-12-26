"""配布用の zip とインストーラー（msi）を target/dist/ に作る。

使い方: python scripts/package.py   （先に cargo build --release --locked を実行する）
WiX Toolset 3 が要る。
"""

import hashlib
import os
import subprocess
import sys
import tomllib
import uuid
import zipfile
from pathlib import Path
from xml.sax.saxutils import quoteattr

from PIL import Image

root = Path(__file__).resolve().parent.parent
version = tomllib.loads((root / "Cargo.toml").read_text("utf-8"))["workspace"]["package"]["version"]
exe = root / "target/release/RustTexEditor.exe"
cli = root / "target/release/texed.exe"
extra = ((root / "docs/CLI.md", "CLI.md"), (root / "agents/texed/SKILL.md", "agents/texed/SKILL.md"))
if not (exe.exists() and cli.exists()):
    sys.exit("先に cargo build --release --locked を実行してください")
wix = Path(os.environ.get("WIX", r"C:\Program Files (x86)\WiX Toolset v3.14")) / "bin"
work, dist = root / "target/installer", root / "target/dist"
work.mkdir(parents=True, exist_ok=True)
dist.mkdir(parents=True, exist_ok=True)

# インストーラーの画面に置く絵。文字は WiX が左上（帯）と右側（最初と最後の画面）に描く。
icon = Image.open(root / "crates/app/assets/icon.ico").convert("RGBA")
for name, size, side, place in (
    ("banner", (493, 58), 40, (440, 9)),
    ("dialog", (493, 312), 104, (30, 104)),
):
    picture = Image.new("RGB", size, "white")
    if name == "dialog":
        picture.paste((232, 240, 250), (0, 0, 164, 312))
    small = icon.resize((side, side), Image.Resampling.LANCZOS)
    picture.paste(small, place, small)
    picture.save(work / f"{name}.bmp")

# 同梱するのは、git に入れた規則だけ。大学の配布物（original/）は、手元にあっても入れない。
listed = subprocess.run(["git", "ls-files", "-z", "templates"], cwd=root, capture_output=True, check=True)
templates = [Path(name) for name in listed.stdout.decode("utf-8").split("\0") if name]
if not templates or any("original" in path.parts for path in templates):
    sys.exit("同梱するテンプレートの一覧がおかしい")


def fragment() -> str:
    """テンプレートのフォルダとファイルを、WiX の部品として書く。"""
    space = uuid.UUID("5c0c2f0a-7b0e-4c55-9a5b-0d3f5a9e7b11")
    key = lambda path: "t" + uuid.uuid5(space, path.as_posix()).hex
    folders = sorted({parent for path in templates for parent in path.parents if parent.parts})

    def tree(parent: Path) -> str:
        inside = "".join(tree(folder) for folder in folders if folder.parent == parent)
        return inside if parent == Path() else f"<Directory Id='{key(parent)}' Name={quoteattr(parent.name)}>{inside}</Directory>"

    parts = []
    for folder in folders:
        files = "".join(f"<File Id='f{key(path)}' Source={quoteattr(str(path))} />"
                        for path in templates if path.parent == folder)
        guid = str(uuid.uuid5(space, "component/" + folder.as_posix())).upper()
        parts.append(
            f"<Component Id='c{key(folder)}' Directory='{key(folder)}' Guid='{guid}' Win64='yes'>{files}"
            f"<RemoveFolder Id='r{key(folder)}' On='uninstall' />"
            f"<RegistryValue Root='HKCU' Key='Software\\RustTexEditor\\Templates' Name={quoteattr(folder.as_posix())}"
            " Type='integer' Value='1' KeyPath='yes' /></Component>")
    return ("<?xml version='1.0' encoding='utf-8'?><Wix xmlns='http://schemas.microsoft.com/wix/2006/wi'><Fragment>"
            f"<DirectoryRef Id='INSTALLFOLDER'>{tree(Path())}</DirectoryRef>"
            f"<ComponentGroup Id='Templates'>{''.join(parts)}</ComponentGroup></Fragment></Wix>")


(work / "templates.wxs").write_text(fragment(), encoding="utf-8")

name = f"RustTexEditor-{version}-x64"
package, installer = dist / f"{name}.zip", dist / f"{name}.msi"
with zipfile.ZipFile(package, "w", zipfile.ZIP_DEFLATED, compresslevel=9) as archive:
    for path, inside in ((exe, exe.name), (cli, cli.name), *extra, (root / "LICENSE", "LICENSE.txt"),
                         (root / "THIRD-PARTY.md", "THIRD-PARTY.md")):
        archive.write(path, f"RustTexEditor/{inside}")
    for path in templates:
        archive.write(root / path, f"RustTexEditor/{path.as_posix()}")

for command in (
    [wix / "candle.exe", "-nologo", "-arch", "x64", f"-dVersion={version}",
     "-out", f"{work}{os.sep}", "installer/app.wxs", work / "templates.wxs"],
    [wix / "light.exe", "-nologo", "-ext", "WixUIExtension", "-cultures:ja-jp", "-loc", "installer/ja-jp.wxl", "-spdb",
     "-sice:ICE91",  # 利用者ごと専用なので、全員向けに入れる場合の注意は当たらない
     "-out", installer, work / "app.wixobj", work / "templates.wixobj"],
):
    if subprocess.run(list(map(str, command)), cwd=root).returncode:
        sys.exit("インストーラーを作れなかった")

sums = [f"{hashlib.sha256(path.read_bytes()).hexdigest()}  {path.name}" for path in (package, installer)]
(dist / "SHA256SUMS.txt").write_text("\n".join(sums) + "\n", encoding="utf-8")
for path in (package, installer):
    print(f"{path.name}  {path.stat().st_size / 1e6:.1f} MB")
