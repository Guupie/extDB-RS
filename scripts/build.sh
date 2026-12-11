#!/usr/bin/env bash
# Release build + package into dist/@extDB3 (Linux).
set -euo pipefail
cd "$(dirname "$0")/.."

cargo build --release
python3 scripts/package.py --target-dir target/release --out dist/@extDB3
