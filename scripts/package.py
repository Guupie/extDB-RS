#!/usr/bin/env python3
"""Assemble dist/@extDB3/ from a cargo release build (stdlib only).

Usage:
  python3 scripts/package.py [--target-dir target/release] [--out dist/@extDB3]
                             [--bin PATH]

Copies the built library under the four drop-in filenames
(extDB3.dll / extDB3_x64.dll / extDB3.so / extDB3_x64.so — the non-_x64
names are byte-identical copies of the 64-bit build), the config
template, the addon PBO, the example sql_custom/ config, writes a
logs/ placeholder and SHA256SUMS.txt next to the output directory.
"""
import argparse
import hashlib
import os
import shutil
import sys


def sha256(path: str) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--target-dir", default=os.path.join("target", "release"))
    ap.add_argument("--out", default=os.path.join("dist", "@extDB3"))
    ap.add_argument("--bin", default=None, help="explicit library path (overrides --target-dir discovery)")
    args = ap.parse_args()

    repo = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    out = args.out if os.path.isabs(args.out) else os.path.join(os.getcwd(), args.out)
    if os.path.isdir(out):
        shutil.rmtree(out)
    os.makedirs(out)

    # --- binaries -----------------------------------------------------
    candidates = []
    if args.bin:
        candidates.append(args.bin)
    else:
        candidates.append(os.path.join(args.target_dir, "extdb3.dll"))
        candidates.append(os.path.join(args.target_dir, "libextdb3.so"))
        candidates.append(os.path.join(args.target_dir, "extdb3.so"))
    found = [c for c in candidates if os.path.isfile(c)]
    if not found:
        print(f"error: no built library found in {candidates}", file=sys.stderr)
        return 1
    for src in found:
        if src.endswith(".dll"):
            names = ["extDB3.dll", "extDB3_x64.dll"]
        else:
            names = ["extDB3.so", "extDB3_x64.so"]
        for name in names:
            shutil.copy2(src, os.path.join(out, name))
            print(f"  {name}  <- {src}")

    # --- config template ------------------------------------------------
    shutil.copy2(os.path.join(repo, "packaging", "extdb3-conf.ini"), os.path.join(out, "extdb3-conf.ini"))

    # --- addon PBO --------------------------------------------------------
    addons = os.path.join(out, "addons")
    os.makedirs(addons)
    shutil.copy2(os.path.join(repo, "packaging", "addons", "extdb3.pbo"), os.path.join(addons, "extdb3.pbo"))

    # --- example sql_custom -------------------------------------------------
    custom_dst = os.path.join(out, "sql_custom")
    shutil.copytree(os.path.join(repo, "packaging", "sql_custom"), custom_dst)

    # --- logs placeholder -----------------------------------------------------
    logs = os.path.join(out, "logs")
    os.makedirs(logs)
    with open(os.path.join(logs, ".gitkeep"), "w") as f:
        f.write("extDB3 log files are written under logs/<Y>/<M>/<D>/<H>-<M>-<S>\n")

    # --- SHA256SUMS.txt (next to @extDB3) --------------------------------------
    parent = os.path.dirname(out)
    lines = []
    for root, _dirs, files in os.walk(out):
        for name in sorted(files):
            path = os.path.join(root, name)
            rel = os.path.relpath(path, parent).replace(os.sep, "/")
            lines.append(f"{sha256(path)}  {rel}")
    sums_path = os.path.join(parent, "SHA256SUMS.txt")
    with open(sums_path, "w") as f:
        f.write("\n".join(sorted(lines)) + "\n")

    print(f"packaged -> {out}")
    print(f"wrote    -> {sums_path}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
