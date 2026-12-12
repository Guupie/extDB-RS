#!/usr/bin/env python3
# Copyright (C) 2026 Luke Grandke
# SPDX-License-Identifier: GPL-3.0-or-later
# See LICENSE and NOTICE in the repository root.
"""Aggregate bench raw logs (from run-bench.ps1) into median tables.

Usage: python scripts/bench/aggregate.py <results-dir>
Reads <label>-r<n>.txt files, reports median SYNC/ASYNC/TABLE qps and peak
memory (MiB) per configuration, plus the actual worker-thread count parsed
from each run's extDB3 log (last "Setting up N Worker Threads" line).
"""
import codecs
import pathlib
import re
import statistics
import sys

ORDER = ["old-auto", "new-auto-off", "new-auto-on"]


def read_text(path):
    """Tee-Object logs may be UTF-16LE (PS 5.1 default); handle both.

    UTF-16LE ASCII decodes "successfully" as UTF-8 with embedded NULs, so
    sniff for NUL bytes / BOMs instead of relying on decode errors."""
    raw = pathlib.Path(path).read_bytes()
    if raw.startswith((codecs.BOM_UTF16_LE, codecs.BOM_UTF16_BE)) or b"\x00" in raw[:256]:
        return raw.decode("utf-16", "replace")
    return raw.decode("utf-8-sig", "replace")


def parse_run(text):
    out = {}
    for key in ("SYNC", "SYNCTABLE", "ASYNC", "TABLE"):
        m = re.search(rf"^{key} .*?qps=(\d+).*?errors=(\d+)", text, re.M)
        if m:
            out[key] = (int(m.group(1)), int(m.group(2)))
    m = re.search(r"peak_ws=(\d+) peak_priv=(\d+)", text)
    if m:
        out["ws"], out["priv"] = int(m.group(1)), int(m.group(2))
    m = re.search(r"^peak_ws=", text, re.M)
    m2 = re.search(r"warm_ws=(\d+)", text)
    if m2:
        out["warm_ws"] = int(m2.group(1))
    m = re.search(r"^VERSION=(\S+)", text, re.M)
    if m:
        out["version"] = m.group(1)
    return out


def actual_threads(run_dir):
    last = None
    logs = run_dir / "logs"
    if logs.is_dir():
        for p in sorted(logs.rglob("*")):
            if p.is_file():
                try:
                    t = read_text(p)
                except OSError:
                    continue
                for mm in re.finditer(r"Setting up (\d+) Worker Threads", t):
                    last = int(mm.group(1))
    return last


def main():
    root = pathlib.Path(sys.argv[1])
    runs = {}
    for f in sorted(root.glob("*.txt")):
        m = re.match(r"(.+)-r\d+\.txt$", f.name)
        if not m:
            continue
        label = m.group(1)
        runs.setdefault(label, []).append((f, parse_run(read_text(f))))

    def med(label, fn):
        vals = [fn(d) for _, d in runs.get(label, []) if d]
        return statistics.median(vals) if vals else float("nan")

    mib = 1024 * 1024
    print("| Config | Cfg threads | Actual workers (log) | Version | "
          "SYNC qps | SYNC table qps | ASYNC `SELECT 1` qps | ASYNC table qps | "
          "Peak WS MiB | Peak private MiB |")
    print("| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |")
    for label in ORDER:
        if label not in runs:
            continue
        items = runs[label]
        errs = sum(d.get(k, (0, 0))[1] for _, d in items for k in ("SYNC", "SYNCTABLE", "ASYNC", "TABLE"))
        threads = []
        for f, _ in items:
            run_dir = root / "runs" / f.stem
            threads.append(actual_threads(run_dir))
        actual = "/".join(str(t) for t in threads)
        ver = items[0][1].get("version", "?")
        print(f"| {label} | {label.split('-', 1)[1]} | {actual} | {ver} | "
              f"{med(label, lambda d: d.get('SYNC', (0,0))[0]):,.0f} | "
              f"{med(label, lambda d: d.get('SYNCTABLE', (0,0))[0]):,.0f} | "
              f"{med(label, lambda d: d.get('ASYNC', (0,0))[0]):,.0f} | "
              f"{med(label, lambda d: d.get('TABLE', (0,0))[0]):,.0f} | "
              f"{med(label, lambda d: d.get('ws', 0)) / mib:.1f} | "
              f"{med(label, lambda d: d.get('priv', 0)) / mib:.1f} (errors={errs}) |")

    print("\nPer-rep detail:")
    for f in sorted(root.glob("*.txt")):
        d = parse_run(read_text(f))
        def g(k):
            return d.get(k, (0, 0))[0]
        print(f"{f.stem}: sync={g('SYNC')} synctable={g('SYNCTABLE')} async={g('ASYNC')} table={g('TABLE')} "
              f"peak_ws={d.get('ws', 0)/mib:.1f}MiB peak_priv={d.get('priv', 0)/mib:.1f}MiB")


if __name__ == "__main__":
    main()
