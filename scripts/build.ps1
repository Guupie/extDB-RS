# Release build + package into dist/@extDB3 (Windows).
$ErrorActionPreference = "Stop"
Set-Location (Join-Path $PSScriptRoot "..")

$env:RUSTFLAGS = "-C target-feature=+crt-static"
cargo build --release
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
python scripts\package.py --target-dir target\release --out dist\@extDB3
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
