"""起動から最初の画面の表示までを測る（既定は5回。中央値を出す）。

使い方: python scripts/startup.py [回数] [exe]
設定は一時フォルダに置くので、普段の設定には触れない。
"""

import os
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

count = int(sys.argv[1]) if len(sys.argv) > 1 else 5
root = Path(__file__).resolve().parent.parent
exe = Path(sys.argv[2]) if len(sys.argv) > 2 else root / "target/release/RustTexEditor.exe"
times: list[int] = []
with tempfile.TemporaryDirectory() as folder:
    report = Path(folder) / "startup.txt"
    env = dict(os.environ, TEXEDITOR_DATA=folder, TE_STARTUP_REPORT=str(report))
    for _ in range(count):
        report.unlink(missing_ok=True)
        start = time.monotonic()
        process = subprocess.Popen([str(exe)], env=env)
        limit = time.monotonic() + 15
        while not (report.exists() and report.read_text()) and time.monotonic() < limit:
            time.sleep(0.002)
        shown = report.exists()
        elapsed = round((time.monotonic() - start) * 1000)
        process.kill()
        process.wait()
        if not shown:
            sys.exit("時間内に画面が出なかった")
        times.append(elapsed)
print(f"起動 {times} ms  中央値 {statistics.median(times)} ms")
