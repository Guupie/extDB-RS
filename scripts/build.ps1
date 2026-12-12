# Copyright (C) 2026 Luke Grandke
# SPDX-License-Identifier: GPL-3.0-or-later
# See LICENSE and NOTICE in the repository root.
# Release build + package into dist/@extDB3 (Windows).
#
# Examples:
#   ./scripts/build.ps1 -Cpu x86-64-v3
#   ./scripts/build.ps1 -Cpu znver4
param(
    [ValidateSet("x86-64", "x86-64-v3", "x86-64-v4", "znver4", "znver5")]
    [string]$Cpu = "x86-64"
)

$ErrorActionPreference = "Stop"
Set-Location (Join-Path $PSScriptRoot "..")

$flags = "-C target-feature=+crt-static"
if ($Cpu -ne "x86-64") {
    $flags += " -C target-cpu=$Cpu"
}
if ($env:RUSTFLAGS) {
    $flags = "$flags $env:RUSTFLAGS"
}
$env:RUSTFLAGS = $flags

cargo build --release
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
python scripts\package.py --target-dir target\release --out dist\@extDB3
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
