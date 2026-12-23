"""起動済みのプロセスの、待機時 CPU（PC 全体比）と専有メモリを測る。

使い方: python scripts/measure.py <秒> <PID>...
複数の PID を並べると、同じ時間帯で比べられる。
"""

import json
import subprocess
import sys
import time

import psutil


def private_working_sets(pids: list[int]) -> dict[int, float]:
    """管理者として動くプロセスの値も読めるように、性能カウンターから取る（MB）。"""
    where = " OR ".join(f"IDProcess={pid}" for pid in pids)
    command = (
        f"Get-CimInstance Win32_PerfRawData_PerfProc_Process -Filter '{where}' | "
        "Select-Object IDProcess, WorkingSetPrivate | ConvertTo-Json"
    )
    result = subprocess.run(
        ["powershell", "-NoProfile", "-Command", command], capture_output=True, text=True, check=True
    )
    rows = json.loads(result.stdout)
    rows = rows if isinstance(rows, list) else [rows]
    return {row["IDProcess"]: row["WorkingSetPrivate"] / 2**20 for row in rows}


seconds = float(sys.argv[1])
processes = [psutil.Process(int(pid)) for pid in sys.argv[2:]]
start = time.perf_counter()
before = [sum(p.cpu_times()[:2]) for p in processes]
time.sleep(seconds)
elapsed = time.perf_counter() - start
used = [sum(p.cpu_times()[:2]) - old for p, old in zip(processes, before)]
memory = private_working_sets([p.pid for p in processes])
for process, cpu in zip(processes, used):
    share = cpu / elapsed / psutil.cpu_count() * 100
    print(f"{process.name():24} CPU {share:.2f}%  専有メモリ {memory[process.pid]:.1f} MB")
