#!/usr/bin/env bash
# Copyright (C) 2026 Luke Grandke
# SPDX-License-Identifier: GPL-3.0-or-later
# See LICENSE and NOTICE in the repository root.
# Release build + package into dist/@extDB3 (Linux).
#
# Examples:
#   ./scripts/build.sh x86-64-v3
#   ./scripts/build.sh znver5
set -euo pipefail
cd "$(dirname "$0")/.."

CPU="${1:-x86-64}"
case "$CPU" in
  x86-64|x86-64-v3|x86-64-v4|znver4|znver5) ;;
  *)
    echo "usage: $0 [x86-64|x86-64-v3|x86-64-v4|znver4|znver5]" >&2
    exit 2
    ;;
esac

if [ "$CPU" != "x86-64" ]; then
  RUSTFLAGS="-C target-cpu=$CPU${RUSTFLAGS:+ $RUSTFLAGS}"
  export RUSTFLAGS
fi

cargo build --release
python3 scripts/package.py --target-dir target/release --out dist/@extDB3
