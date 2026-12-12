# Copyright (C) 2026 Luke Grandke
# SPDX-License-Identifier: GPL-3.0-or-later
# See LICENSE and NOTICE in the repository root.
<#
.SYNOPSIS
    Benchmark old extDB3 (C++) vs extDB-RS (Rust) DLLs head-to-head.

.DESCRIPTION
    Builds scripts\bench\bench.c if needed, then for each configuration
    (impl x worker-thread count) runs fresh bench processes that load the
    DLL by path and measure, against a real MySQL/MariaDB via the SQF wire
    protocol (protocol BENCH, database section benchdb):

      SYNC      : sequential 0:BENCH:SELECT 1
      SYNCTABLE : sequential 0:BENCH:<TableQuery> (calling thread)
      ASYNC     : windowed  2:BENCH:SELECT 1 (polled with 4:<id>)
      TABLE     : windowed  2:BENCH:<TableQuery> (polled with 4:<id>)

    DB connection settings are borrowed from an existing extdb3-conf.ini
    (-Config, e.g. your @extDB3 / @dg_server folder). The password is read
    from it and only written into throwaway per-run configs under -OutDir;
    it is never printed. Per-run raw output lands in <OutDir>\<label>-r<n>.txt,
    full run dirs (dll copy + ini + extDB3 logs) under <OutDir>\runs\.
    Finish with:  python scripts\bench\aggregate.py <OutDir>

    Worker counts tested: auto (0) only, i.e. one worker per logical CPU
    (16 on a 9800X3D: 8 cores / 16 SMT threads) for both DLLs -- no
    explicit counts and no oversubscribed 32-worker configs. The new DLL
    is run twice, with Thread Affinity off and on (the old DLL ignores
    that key), so pinning is A/B-measured at the auto worker count.
    Both Thread and Threads keys are written so old (Threads only) and
    new (Threads wins) see the same value. Config order alternates per
    rep (reversed on even reps) so server-state drift hits both sides.

.PARAMETER Config
    Existing extdb3-conf.ini to borrow IP/Port/Username/Password/Database from.
.PARAMETER OldDll
    Path to the original extDB3_x64.dll (tbbmalloc_x64.dll next to it or in
    its parent directory is copied alongside when present).
.PARAMETER NewDll
    Path to the extDB-RS DLL (default: target\release\extdb3.dll).
#>
param(
    [string]$Config = "H:\SteamLibrary\steamapps\common\Arma 3 Server\@dg_server\extdb3-conf.ini",
    [string]$OldDll = "G:\Windows\Downloads\extDB3-master\extDB3-master\@extDB3\extDB3_x64.dll",
    [string]$NewDll = "",
    [string]$OutDir = "",
    [int]$Reps = 5,
    [int]$SyncN = 3000,
    [int]$SyncTableN = 10000,
    [int]$AsyncN = 30000,
    [int]$TableN = 10000,
    [int]$Window = 512,
    [string]$TableQuery = "SELECT * FROM gangs LIMIT 3"
)

$ErrorActionPreference = "Stop"
$repo = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
if (-not $NewDll) { $NewDll = Join-Path $repo "target\release\extdb3.dll" }
if (-not $OutDir) {
    $OutDir = Join-Path $env:TEMP ("extdb3-bench-" + (Get-Date -Format "yyyyMMdd-HHmmss"))
}
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
Write-Output "outdir: $OutDir"

# ---- borrow DB credentials from an existing extdb3-conf.ini (never printed) ----
$sections = @{}
$cur = ""
foreach ($line in Get-Content -LiteralPath $Config) {
    $t = $line.Trim()
    if ($t -match '^\[(.+)\]$') { $cur = $Matches[1].Trim(); $sections[$cur] = @{}; continue }
    if ($t -match '^([^=;]+)=(.*)$' -and $cur) {
        $sections[$cur][$Matches[1].Trim()] = $Matches[2].Trim()
    }
}
$db = $null
foreach ($name in $sections.Keys) {
    if ($name -in @("Main", "Log")) { continue }
    $s = $sections[$name]
    if ($s.ContainsKey("IP") -and $s.ContainsKey("Username") -and $s.ContainsKey("Database")) { $db = $s; break }
}
if (-not $db) { throw "no [section] with IP/Username/Database found in $Config" }
Write-Output ("db: {0}:{1} user={2} database={3}" -f $db.IP, $db.Port, $db.Username, $db.Database)

# ---- build bench.exe if missing ----
$benchExe = Join-Path $OutDir "bench.exe"
if (-not (Test-Path -LiteralPath $benchExe)) {
    $vcvars = Get-ChildItem "C:\Program Files\Microsoft Visual Studio\2022\*\VC\Auxiliary\Build\vcvarsall.bat" -ErrorAction SilentlyContinue | Select-Object -First 1
    if (-not $vcvars) { throw "vcvarsall.bat not found; build scripts\bench\bench.c manually: cl /O2 bench.c psapi.lib" }
    $src = Join-Path $PSScriptRoot "bench.c"
    cmd /c "`"$($vcvars.FullName)`" x64 >nul 2>&1 && cl /nologo /O2 /W3 `"$src`" /Fe:`"$benchExe`" psapi.lib"
    if ($LASTEXITCODE -ne 0) { throw "bench.c build failed" }
}

# ---- tbbmalloc for the old DLL (its extDB3_x64.dll depends on it) ----
$tbb = @((Join-Path (Split-Path $OldDll) "tbbmalloc_x64.dll"),
         (Join-Path (Split-Path (Split-Path $OldDll)) "tbbmalloc_x64.dll")) |
       Where-Object { Test-Path -LiteralPath $_ } | Select-Object -First 1

$configs = @(
    @{ Label = "old-auto";    Dll = $OldDll; Threads = 0; Impl = "old" },
    @{ Label = "new-auto-off"; Dll = $NewDll; Threads = 0; Impl = "new"; Affinity = $false },
    @{ Label = "new-auto-on";  Dll = $NewDll; Threads = 0; Impl = "new"; Affinity = $true }
)

function Write-BenchIni([string]$Path, [int]$Threads, [object]$Affinity) {
    # $Affinity: $null (old DLL: key omitted, it ignores it anyway),
    # $true/$false (new DLL A/B). Explicit booleans so the measured
    # setting never depends on the DLL's current default.
    $affLine = if ($null -eq $Affinity) { "" } else { "Thread Affinity = $($Affinity.ToString().ToLower())" }
    $ini = @"
[Main]
Version = 1
Randomize Config File = false
Allow Reset = false
Thread = $Threads
Threads = $Threads
$affLine

[Log]
Flush = true

[benchdb]
IP = $($db.IP)
Port = $($db.Port)
Username = $($db.Username)
Password = $($db.Password)
Database = $($db.Database)
"@
    Set-Content -LiteralPath $Path -Value $ini -Encoding ASCII
}

foreach ($rep in 1..$Reps) {
    # Alternate config order per rep so drift/order effects do not
    # systematically favour the config that always runs first/last.
    $repConfigs = if ($rep % 2 -eq 0) { @($configs[-1..-($configs.Count)]) } else { $configs }
    foreach ($cfg in $repConfigs) {
        $label = "$($cfg.Label)-r$rep"
        $dir = Join-Path $OutDir "runs\$label"
        New-Item -ItemType Directory -Force -Path $dir | Out-Null
        Copy-Item -LiteralPath $cfg.Dll -Destination (Join-Path $dir "extDB3_x64.dll") -Force
        if ($cfg.Impl -eq "old" -and $tbb) { Copy-Item -LiteralPath $tbb -Destination $dir -Force }
        $aff = if ($cfg.ContainsKey("Affinity")) { $cfg.Affinity } else { $null }
        Write-BenchIni (Join-Path $dir "extdb3-conf.ini") $cfg.Threads $aff
        $log = Join-Path $OutDir "$label.txt"
        Write-Output "=== $label (threads=$($cfg.Threads) affinity=$aff) ==="
        & $benchExe (Join-Path $dir "extDB3_x64.dll") $SyncN $AsyncN $TableN $Window $TableQuery $SyncTableN |
            Tee-Object -FilePath $log
        if ($LASTEXITCODE -ne 0) { throw "bench failed for $label (see $log)" }
    }
}
Write-Output "done. raw logs in $OutDir ; aggregate with:"
Write-Output "  python scripts\bench\aggregate.py `"$OutDir`""
