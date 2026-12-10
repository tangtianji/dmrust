#!/usr/bin/env python3
"""3-driver complex-scenario benchmark orchestrator + aggregator.

Protocol: 3 rounds per driver; 10 s pause between rounds; 30 s pause between
drivers (server cooldown / fair measurement).  Each round is a separate
process so per-round isolation is clean.

Drivers:
  dmrust    bench-compare/src/bin/complex_bench.rs  (CX_DRIVER=dmrust,  schema test1)
  dmpython  tools/complex_bench_dmPython.py          (schema test3)
  dmpure    bench-compare/src/bin/complex_bench.rs  (CX_DRIVER=dmpure,  schema test2)

Usage:
  source tools/env.sh && python3 tools/complex_bench.py [--quick] [--rounds N]

Writes the summary to tools/complex_bench_results.md and prints it.
Python 3.6 compatible.
"""
import os
import re
import subprocess
import sys
import time
from statistics import mean

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BENCH = os.path.join(ROOT, "bench-compare")

DRIVERS = [
    ("dmrust", ["cargo", "run", "--release", "--bin", "complex_bench"],
     {"CX_DRIVER": "dmrust"}, BENCH),
    ("dmpython", ["python3", "tools/complex_bench_dmPython.py"],
     {}, ROOT),
    ("dmpure", ["cargo", "run", "--release", "--bin", "complex_bench"],
     {"CX_DRIVER": "dmpure"}, BENCH),
]

SCENARIOS = [
    "join", "aggregate", "subquery", "pagination", "txn_mixed",
    "types_write", "types_read", "bulk_load", "bulk_read", "pool_concurrent",
]

RESULT_RE = re.compile(
    r"RESULT driver=(\S+) scenario=(\S+) rows=(\d+) ms=(\S+) rate=(\S+)(?: err=(.*))?"
)


def run_round(driver, cmd, extra, cwd, rnd):
    env = dict(os.environ)
    env.update(extra)
    env["CX_ROUND"] = str(rnd)
    p = subprocess.run(
        cmd, env=env, cwd=cwd,
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, universal_newlines=True,
    )
    out = {}
    for line in (p.stdout or "").splitlines():
        m = RESULT_RE.match(line)
        if m:
            d, s, rows, ms, rate, err = m.groups()
            out[s] = (float(rate), float(ms), int(rows), err)
            tag = "ERR " + err if err else ""
            print("  [%s r%d] %-14s %8d rows  %9.2f ms  %10s rows/s %s"
                  % (driver, rnd, s, int(rows), float(ms), rate, tag), flush=True)
    if p.returncode != 0:
        tail = "\n".join((p.stderr or "").splitlines()[-6:])
        print("  [%s r%d] PROCESS FAILED rc=%d\n%s" % (driver, rnd, p.returncode, tail),
              flush=True)
    return out


def main():
    rounds = 3
    if "--quick" in sys.argv:
        rounds = 1
    for a in sys.argv:
        if a.startswith("--rounds="):
            rounds = int(a.split("=", 1)[1])

    rates = {}   # (driver, scenario) -> [rate per round]
    detail = {}  # (driver, scenario) -> [(rate, ms) per round]
    for di, (driver, cmd, extra, cwd) in enumerate(DRIVERS):
        print("=== driver %s (%d rounds) ===" % (driver, rounds), flush=True)
        for rnd in range(1, rounds + 1):
            r = run_round(driver, cmd, extra, cwd, rnd)
            for s in SCENARIOS:
                rates.setdefault((driver, s), [])
                detail.setdefault((driver, s), [])
                if s in r:
                    rates[(driver, s)].append(r[s][0])
                    detail[(driver, s)].append((r[s][0], r[s][1]))
                else:
                    rates[(driver, s)].append(None)
                    detail[(driver, s)].append(None)
            if rnd < rounds:
                print("  ... sleeping 10s (round gap)", flush=True)
                time.sleep(10)
        if di < len(DRIVERS) - 1:
            print("... sleeping 30s (driver gap)", flush=True)
            time.sleep(30)

    # ---- aggregate ----
    drivers = [d for d, _, _, _ in DRIVERS]
    lines = []
    lines.append("## 复杂场景对比结果")
    lines.append("")
    lines.append("环境：DM8 @ 内网测试环境；每驱动 %d 轮，轮间 10s，驱动间 30s；"
                 "数据形状三驱动一致（20k 行基础表 / 2k 行宽表 / 4×5k 并发）。" % rounds)
    lines.append("")
    lines.append("| 场景 | " + " | ".join(drivers) + " | 最优 |")
    lines.append("|---|" + "---:|" * len(drivers) + ":--:|")
    for s in SCENARIOS:
        cells = []
        best_driver, best_val = None, -1.0
        for d in drivers:
            vals = [v for v in rates[(d, s)] if v is not None and v > 0]
            if vals:
                m = mean(vals)
                cells.append("{:,.0f}".format(m))
                if m > best_val:
                    best_val, best_driver = m, d
            else:
                cells.append("—")
        lines.append("| %s | %s | %s |" % (s, " | ".join(cells), best_driver or "—"))
    lines.append("")
    lines.append("### 每轮明细（rows/s）")
    lines.append("")
    lines.append("| 场景 | 驱动 | " + " | ".join("r%d" % (i + 1) for i in range(rounds)) + " |")
    lines.append("|---|---|" + "---:|" * rounds)
    for s in SCENARIOS:
        for d in drivers:
            cells = []
            for v in rates[(d, s)]:
                cells.append("{:,.0f}".format(v) if (v and v > 0) else "—")
            lines.append("| %s | %s | %s |" % (s, d, " | ".join(cells)))
    table = "\n".join(lines)
    print()
    print(table)

    out_path = os.path.join(ROOT, "tools", "complex_bench_results.md")
    with open(out_path, "w") as f:
        f.write(table + "\n")
    print("\nwritten: %s" % out_path)


if __name__ == "__main__":
    main()