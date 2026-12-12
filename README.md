# extDB-RS

<div align="center">

[![Build status](https://img.shields.io/github/actions/workflow/status/tall1on/extDB-RS/build.yml?branch=main&style=flat-square&label=build)](https://github.com/tall1on/extDB-RS/actions/workflows/build.yml)
[![Release status](https://img.shields.io/github/actions/workflow/status/tall1on/extDB-RS/release.yml?branch=main&style=flat-square&label=release)](https://github.com/tall1on/extDB-RS/actions/workflows/release.yml)
[![Latest release](https://img.shields.io/github/v/release/tall1on/extDB-RS?style=flat-square&sort=semver)](https://github.com/tall1on/extDB-RS/releases/latest)
[![Total downloads (all releases)](https://img.shields.io/github/downloads/tall1on/extDB-RS/total?style=flat-square&label=total%20downloads)](https://github.com/tall1on/extDB-RS/releases)

[![License: GPL-3.0-or-later](https://img.shields.io/badge/license-GPL--3.0--or--later-blue?style=flat-square)](https://github.com/tall1on/extDB-RS/blob/main/LICENSE)
[![Platform: Windows | Linux x86_64](https://img.shields.io/badge/platform-Windows%20%7C%20Linux%20x86__64-informational?style=flat-square)](https://github.com/tall1on/extDB-RS/releases/latest)
[![Stars](https://img.shields.io/github/stars/tall1on/extDB-RS?style=flat-square)](https://github.com/tall1on/extDB-RS)
[![Forks](https://img.shields.io/github/forks/tall1on/extDB-RS?style=flat-square)](https://github.com/tall1on/extDB-RS/forks)

</div>

A pure-Rust, drop-in rebuild of [extDB3](https://bitbucket.org/torndeco/extdb3)
1.032 for Arma 3 dedicated servers — same `@extDB3/` layout, same
`extdb3-conf.ini`, same `sql_custom/*.ini`, same addon PBO, same SQF wire
protocol — with one headline fix: **stock MySQL 8.4 works out of the box**
(via `caching_sha2_password` authentication, including the RSA full-auth
path over plaintext TCP — no TLS, no server flags).

- Windows + Linux, x86_64 only. No 32-bit builds.
- Windows binaries are built with a static CRT (`+crt-static`): no VC++
  redistributable needed. The library depends only on system libraries.
- Worker threads default to **1 per logical CPU** (16 on an 8-core/16-thread CPU; no legacy 6/8 caps).

## Install (drop-in over an existing @extDB3)

1. Stop the server.
2. Replace the binaries in `@extDB3/`:
   - `extDB3_x64.dll` / `extDB3.dll` from `extDB3.dll` + `extDB3_x64.dll`
   - `extDB3_x64.so` / `extDB3.so` from `extDB3.so` + `extDB3_x64.so`
   (the non-`_x64` names are byte-identical copies of the 64-bit build).
3. **Keep** your existing `extdb3-conf.ini`, `sql_custom/*.ini` and
   `addons/extdb3.pbo` unchanged.
4. Start the server.

### ⚠️ `9:VERSION` returns `"0.4"` — fix your SQF version gate

extDB-RS reports version `0.4` (crate version). The bundled PBO only
checks that the reply is non-empty, so the addon loads fine — **but**
the community init examples (`init_sql_example.sqf` /
`init_sql_custom_example.sqf`) and frameworks in the Altis Life family
abort when `parseNumber < 1.026`:

```sqf
_result = "extDB3" callExtension "9:VERSION";
if (parseNumber _result < 1.026) exitWith { diag_log "extDB3 version too old"; };
```

Drop or relax that check (e.g. only require a non-empty result) when
adopting extDB-RS. This is the one deliberate wire-visible break.

## MySQL 8.4 / MariaDB account notes

- **MySQL 8.4**: `mysql_native_password` is disabled by default (gone in
  9.0). Use the default `caching_sha2_password` accounts — extDB-RS
  handles the first-login RSA exchange automatically, no TLS or
  `--get-server-public-key` server config required:

  ```sql
  CREATE USER 'arma'@'%' IDENTIFIED WITH caching_sha2_password BY 'secret';
  GRANT ALL ON mydb.* TO 'arma'@'%';
  ```

- **MariaDB**: default `mysql_native_password` accounts work, and
  `IDENTIFIED VIA ed25519` accounts are supported too (`client_ed25519`
  is compiled in).

- Connection charset is `utf8mb4` (the original's `utf8` is the
  deprecated utf8mb3 alias — emoji/4-byte text now round-trips).

## Configuration (`extdb3-conf.ini`)

No new keys are required; the shipped template works as-is.

- `Main.Thread` / `Main.Threads` — worker threads. **Both** spellings are
  read (`Threads` wins). Absent/0/unparsable = auto (**1 worker per
  logical CPU**, min 2 — `available_parallelism`, i.e. SMT threads count
  separately: 16 workers on an 8-core/16-thread CPU such as the
  9800X3D). Manual values 1–256 are honoured; set one above the
  logical-CPU count to oversubscribe deliberately. ⚠️ Each registered
  database keeps up to *worker-count* pooled connections: with
  `Thread=0` on a 64-logical-CPU host and several `[Database]`
  sections, total connections can approach `64 × sections` — check
  your server's `max_connections`.
- `Main.Thread Affinity` — pin worker (and reaper) threads round-robin
  to logical CPUs so they don't migrate ("flap") between cores and lose
  cache warmth; with the default workers that's one worker per logical
  CPU. **Default `false`** (placement left to the OS scheduler):
  interleaved A/B measurement on the bench host showed pinning cost
  throughput at the 16-worker auto (−28% async `SELECT 1`, −13% table
  rows; see Performance notes) — a woken worker must wait for its
  pinned CPU instead of
  running wherever the scheduler finds a free one. Set `true` to pin
  anyway.
  Windows uses processor-group affinity (correct beyond 64 logical
  processors), Linux uses `sched_setaffinity` over the CPUs the process
  is allowed on; other platforms just log "unpinned" and carry on. The
  synchronous path running on the Arma calling thread is never pinned —
  that thread belongs to the host process.
- `Main.Allow Reset` — enables `9:RESET`.
- `Main.Randomize Config File` — renames the ini to
  `extdb3-conf-<8 random chars>.ini` after loading (direct-next-to-library
  discovery only, as before).
- `Log.Flush` — flush the log file after every record (default on).
- `Log.Slow Query Log` — **opt-in** (default off) slow-query logging to
  the main log. No fixed-ms threshold: each statement (SQL + SQL_CUSTOM,
  connection checkout excluded) is judged against the **global typical**
  statement time so far — the geometric mean of all statement durations
  this run, with the cutoff widened by their log-space spread (`sigma`):
  slow ≥ max(8 × typical, e^(3σ) × typical, 1 ms); very-slow ≥
  max(32 × typical, e^(5σ) × typical, 10 ms). The first 64 statements
  only form the baseline, and when off statements aren't timed at all.
  Example line:
  `SlowQuery[slow] duration=5.000ms typical=0.100ms cutoff=1.000ms ratio=50.0x samples=12345 stmt="SQL_CUSTOM GetMoney#1 (text): SELECT ..."`
  Lines include the statement text (SQL_CUSTOM ini templates, never
  bound/substituted values) — leave off if raw SQL may carry secrets.

Config discovery: next to the library first, then one directory up
(`extdb3-conf*.ini`, deterministic). Missing file or `Version != 1`
aborts startup (fail-fast, as the original).

Logs go to `logs/<Y>/<M>/<D>/<H>-<M>-<S>` next to the config,
rotating at 100 MiB × 3 files.

## Behaviour fixes vs extDB3 1.032 (changelog)

Everything not listed here stays byte-compatible (error strings, SQF
formats, retry counts, InsertID wrapping shape `[1,[<id>,[[...]]]]`,
bool-conversion directionality, positional OUTPUT options…).

1. **Unified cell formatting** (text & prepared paths now agree):
   `DATE → [Y,M,D]`, `DATETIME/TIMESTAMP → [Y,M,D,H,M,S]`,
   `TIME → [H,M,S]` (unpadded; zero dates → `[]`); FLOAT/DOUBLE →
   shortest round-trip decimal (prepared floats change from `1.500000`
   to `1.5`); DECIMAL stays as server bytes.
2. **NULL ≠ ""**: NULL converts per null-conversion (`objNull`/`""`);
   empty strings always become `""` (the SQL protocol previously
   conflated them in NULL mode, and SQL_CUSTOM text mode could crash
   on NULL cells).
3. `LOCAL_TIME`/`UTC_TIME` offset arrays apply only the selected
   component (original switch fell through cumulatively).
4. `UPTIME2` works unlocked too.
5. `9:VERSION` → `"0.4"` (see warning above).
6. SQL_CUSTOM text mode: `null` input emits SQL `NULL` (was a bare
   `objNull`); `time` input emits a validated `'YYYY-MM-DD HH:MM:SS'`
   literal (was raw array text); prepared `mysql_escape` is a no-op;
   OUTPUT `remove_quotes` is actually applied (was ignored);
   `time`/`mysql_escape` in OUTPUT lists are accepted-and-ignored
   instead of failing init.
7. Strip-chars mode 2 on **input** aborts with
   `[0,"Error Strip Char Found"]` in both modes (prepared original
   swallowed it).
8. `beguid` on unparsable SteamID → `"ERROR"` everywhere.
9. Single-pass `$CUSTOM_n$` substitution (a token containing
   `$CUSTOM_2$` can no longer be re-substituted — injection fix).
10. Multi-part chunks split on UTF-8 char boundaries.
11. No crashes on malformed input: the dispatcher is fuzz-tested,
    output writes are clamped to `outputSize-1`, config/log path
    traversal is rejected (LOG filenames must sit directly in the log
    directory).

Also fixed en passant: `Thread` (singular, as shipped) is honoured;
highest-input validation in SQL_CUSTOM is the max across **all**
statements of a call (original read a moved-from variable).

## Wire protocol (unchanged)

`0:` sync (calling thread, overflow connection so sync never stalls
behind async load), `1:` async oneway, `2:` async + save (IDs from
100), `4:` single-part get, `5:` multi-part get, `9:` system
(`VERSION`, `LOCAL_TIME`, `UTC_TIME`, `UPTIME`, `UPTIME2`, `DATEADD`,
`LOCK`/`UNLOCK`/`LOCK_STATUS`, `ADD_DATABASE`,
`ADD_DATABASE_PROTOCOL`, `ADD_PROTOCOL`, `RESET`, `OUTPUTSIZE`).

Protocols: `SQL` (raw), `SQL_CUSTOM` (ini-defined; see
`packaging/sql_custom/custom.ini` for a validated example), `LOG`.

## Performance notes

- Pure-Rust `mysql` crate (v28) with a small purpose-built pool:
  prepared statements are cached per connection by the crate; rows are
  streamed straight into the output buffer (no row materialisation);
  default workers = 1 per logical CPU. Worker pinning to logical CPUs
  (`Main.Thread Affinity`) is **off by default** — measured slower
  than OS-scheduler placement (see the numbers below).
  Per-connection packet buffers start at 8 KiB (vendored
  `mysql_common` patch; they grow on demand and shrink back after
  oversized packets), column definitions no longer copy their name
  strings, and the crate's global packet-buffer pool caps spare
  capacity at 256 KiB per buffer.

### Measured: extDB3 1.033 (C++) vs extDB-RS 0.4 (Rust), 12 Dec 2026

Head-to-head on a Ryzen 7 9800X3D (8 cores / 16 threads, Windows 11)
against MySQL 8.4.13 on the LAN (<1 ms RTT). Binaries: stock
`extDB3_x64.dll` reporting version **1.033** (1,575,936 B, plus
`tbbmalloc_x64.dll`) vs a release `extdb3.dll` of extDB-RS (2,608,640 B).
Identical C harness (`scripts/bench/`, loads each DLL by path and drives
the real SQF wire protocol from one client thread, fresh process per
run): sync `0:` `SELECT 1` ×3,000, sync `0:` table query ×10,000
(sequential, calling thread), async `2:` `SELECT 1` ×30,000 and async
`2:` table query ×10,000 (`SELECT * FROM gangs LIMIT 3`, 3 mixed-type
rows, ~0.5 KiB result, windowed), after warmup. **Median of 10 interleaved reps**
(two sessions × 5 reps, config order reversed on even reps), zero
errors in all 30 runs. RAM is the bench process's sampled peak.
Reproduce with:

```powershell
cargo build --release
./scripts/bench/run-bench.ps1 -Config <your extdb3-conf.ini> -OldDll <old extDB3_x64.dll>
python scripts/bench/aggregate.py <outdir>
```

Both DLLs ran with `Thread(s) = 0` (auto = 1 worker per logical CPU,
**16 workers** on this host, log-verified in every run via
"Setting up N Worker Threads"); the new DLL was additionally run with
`Thread Affinity` explicitly on vs off. No explicit worker counts.

| DLL | Workers | SYNC `SELECT 1` | SYNC table rows | ASYNC `SELECT 1` | ASYNC table rows | Peak private |
| --- | --- | --- | --- | --- | --- | --- |
| old | auto (16) | 9,996 | 4,394 | 131,752 | 9,639 | 8.7 MiB |
| new, affinity off | auto (16) | 11,486 | 7,796 | 119,083 | 88,937 | 3.7 MiB |
| new, affinity on | auto (16) | 11,618 | 7,618 | 85,828 | 77,168 | 3.4 MiB |

At matched 16 workers: sync `SELECT 1` +15% vs old, sync table rows
1.8× old (7,796 vs 4,394 qps — the sync path's formatting/overflow
connection, worker-count independent), async `SELECT 1` within ~10%
of old, async table rows 9.2× old, peak private 3.7 vs 8.7 MiB.

**Pinning does not help at 16 workers**, so `Thread Affinity` stays
off by default (opt-in via `Thread Affinity = true`): pinned vs
unpinned is −28% on async `SELECT 1` and −13% on async table rows
(median of 10). Per-rep, pinned was slower on async `SELECT 1` in
10/10 reps with non-overlapping ranges (pinned max 98,092 qps <
unpinned min 112,986 qps) and on async table rows in 8/10 reps. The
sync workloads are unaffected either way (+1% / −2% median, noise —
the calling thread is never pinned).

The throughput above includes two fixes in this repo: (1) a vendored
patch to `mysql_common` (`vendor/mysql_common`, applied via
`[patch.crates-io]`) starting each connection's framed in/out buffers
at 8 KiB instead of upstream's 2 × 4 MiB preallocation (buffers grow
on demand and shrink back after oversized packets; the preallocation
also dominated per-connection RAM), and (2) dispatch-glue hardening
in `src/ext.rs`: a batch-draining MPMC job queue (replacing a
`Mutex<Receiver>` gate), sharded per-job result cells (replacing one
global results mutex), and the protocol resolved once at submit time
and carried in the job (submit-only throughput measured at ~2.8M qps
through the same harness). Building this repo includes both fixes;
the reproduction commands above pick them up automatically.

## Build from source

```bash
cargo build --release
python3 scripts/package.py            # -> dist/@extDB3/
```

Windows (static CRT):

```powershell
./scripts/build.ps1                 # baseline x86-64
./scripts/build.ps1 -Cpu x86-64-v3   # optimized variants also supported:
./scripts/build.ps1 -Cpu x86-64-v4   #   x86-64-v4, znver4, znver5
```

Linux:

```bash
./scripts/build.sh                    # baseline x86-64
./scripts/build.sh x86-64-v3          # optimized variants also supported:
./scripts/build.sh znver4             #   x86-64-v4, znver5
```

### Release builds (GitHub)

GitHub Releases are published automatically, Clubify-style: bump
`[package].version` in `Cargo.toml` and push it to `main`. The release
workflow compares the version against the previous commit, skips
unchanged versions, runs the tests, then builds and publishes a draft
release (verified, then un-drafted) with Windows and Linux zips for:

| Variant     | Minimum CPU                                  |
| ----------- | -------------------------------------------- |
| `x86-64-v3` | AVX/AVX2/BMI/FMA era (Haswell/Zen and newer) |
| `x86-64-v4` | AVX-512F/BW/CD/DQ/VL                         |
| `znver4`    | AMD Zen 4                                    |
| `znver5`    | AMD Zen 5                                    |

Each zip contains a complete `@extDB3/` directory; `x86-64-v3` is the
broad/default optimized choice. A manual **Release → Run workflow**
dispatch re-releases the version currently in `Cargo.toml`.

Interactive test REPL (port of the original test app):

```bash
cargo run --features test-app --bin extdb3-test   # type: test | quit | extDB3 commands
```

Unit tests need no database: `cargo test --lib`.
Integration tests need a server (see `docker-compose.yml` profiles
`mysql97`, `mysql84`, `mysql80`, `mysql57`, `mariadb114`, `mariadb1011`):

```bash
docker compose --profile mysql84 up -d --wait
EXTDB_TEST_DB=1 EXTDB_TEST_PORT=13306 cargo test --test integration -- --ignored
docker compose --profile mysql84 down -v
```

## Licence

GPL-3.0-or-later, following the original extDB3 source headers. The
original `extDB3-License.txt` (CC BY-NC-ND 4.0, addon) and
`extDB3-License-FLOSS-Exception.txt` are preserved in the repo root —
see `LICENSE` (repo owner: please confirm before public release).

### Vendored dependency: `mysql_common`

This project vendors a patched copy of `mysql_common` (0.37.3) in
`vendor/mysql_common`, applied via `[patch.crates-io]`. `mysql_common`
is dual-licensed under the MIT License and the Apache License 2.0
(`MIT OR Apache-2.0`). The full license texts, as shipped in
`vendor/mysql_common/LICENSE-MIT` and `vendor/mysql_common/LICENSE-APACHE`,
follow.

#### MIT License

```
Copyright (c) 2016 Anatoly Ikorsky

Permission is hereby granted, free of charge, to any
person obtaining a copy of this software and associated
documentation files (the "Software"), to deal in the
Software without restriction, including without
limitation the rights to use, copy, modify, merge,
publish, distribute, sublicense, and/or sell copies of
the Software, and to permit persons to whom the Software
is furnished to do so, subject to the following
conditions:

The above copyright notice and this permission notice
shall be included in all copies or substantial portions
of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF
ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED
TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A
PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT
SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY
CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION
OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR
IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER
DEALINGS IN THE SOFTWARE.
```

#### Apache License 2.0

```
                               Apache License
                         Version 2.0, January 2004
                      http://www.apache.org/licenses/

TERMS AND CONDITIONS FOR USE, REPRODUCTION, AND DISTRIBUTION

1. Definitions.

   "License" shall mean the terms and conditions for use, reproduction,
   and distribution as defined by Sections 1 through 9 of this document.

   "Licensor" shall mean the copyright owner or entity authorized by
   the copyright owner that is granting the License.

   "Legal Entity" shall mean the union of the acting entity and all
   other entities that control, are controlled by, or are under common
   control with that entity. For the purposes of this definition,
   "control" means (i) the power, direct or indirect, to cause the
   direction or management of such entity, whether by contract or
   otherwise, or (ii) ownership of fifty percent (50%) or more of the
   outstanding shares, or (iii) beneficial ownership of such entity.

   "You" (or "Your") shall mean an individual or Legal Entity
   exercising permissions granted by this License.

   "Source" form shall mean the preferred form for making modifications,
   including but not limited to software source code, documentation
   source, and configuration files.

   "Object" form shall mean any form resulting from mechanical
   transformation or translation of a Source form, including but
   not limited to compiled object code, generated documentation,
   and conversions to other media types.

   "Work" shall mean the work of authorship, whether in Source or
   Object form, made available under the License, as indicated by a
   copyright notice that is included in or attached to the work
   (an example is provided in the Appendix below).

   "Derivative Works" shall mean any work, whether in Source or Object
   form, that is based on (or derived from) the Work and for which the
   editorial revisions, annotations, elaborations, or other modifications
   represent, as a whole, an original work of authorship. For the purposes
   of this License, Derivative Works shall not include works that remain
   separable from, or merely link (or bind by name) to the interfaces of,
   the Work and Derivative Works thereof.

   "Contribution" shall mean any work of authorship, including
   the original version of the Work and any modifications or additions
   to that Work or Derivative Works thereof, that is intentionally
   submitted to Licensor for inclusion in the Work by the copyright owner
   or by an individual or Legal Entity authorized to submit on behalf of
   the copyright owner. For the purposes of this definition, "submitted"
   means any form of electronic, verbal, or written communication sent
   to the Licensor or its representatives, including but not limited to
   communication on electronic mailing lists, source code control systems,
   and issue tracking systems that are managed by, or on behalf of, the
   Licensor for the purpose of discussing and improving the Work, but
   excluding communication that is conspicuously marked or otherwise
   designated in writing by the copyright owner as "Not a Contribution."

   "Contributor" shall mean Licensor and any individual or Legal Entity
   on behalf of whom a Contribution has been received by Licensor and
   subsequently incorporated within the Work.

2. Grant of Copyright License. Subject to the terms and conditions of
   this License, each Contributor hereby grants to You a perpetual,
   worldwide, non-exclusive, no-charge, royalty-free, irrevocable
   copyright license to reproduce, prepare Derivative Works of,
   publicly display, publicly perform, sublicense, and distribute the
   Work and such Derivative Works in Source or Object form.

3. Grant of Patent License. Subject to the terms and conditions of
   this License, each Contributor hereby grants to You a perpetual,
   worldwide, non-exclusive, no-charge, royalty-free, irrevocable
   (except as stated in this section) patent license to make, have made,
   use, offer to sell, sell, import, and otherwise transfer the Work,
   where such license applies only to those patent claims licensable
   by such Contributor that are necessarily infringed by their
   Contribution(s) alone or by combination of their Contribution(s)
   with the Work to which such Contribution(s) was submitted. If You
   institute patent litigation against any entity (including a
   cross-claim or counterclaim in a lawsuit) alleging that the Work
   or a Contribution incorporated within the Work constitutes direct
   or contributory patent infringement, then any patent licenses
   granted to You under this License for that Work shall terminate
   as of the date such litigation is filed.

4. Redistribution. You may reproduce and distribute copies of the
   Work or Derivative Works thereof in any medium, with or without
   modifications, and in Source or Object form, provided that You
   meet the following conditions:

   (a) You must give any other recipients of the Work or
       Derivative Works a copy of this License; and

   (b) You must cause any modified files to carry prominent notices
       stating that You changed the files; and

   (c) You must retain, in the Source form of any Derivative Works
       that You distribute, all copyright, patent, trademark, and
       attribution notices from the Source form of the Work,
       excluding those notices that do not pertain to any part of
       the Derivative Works; and

   (d) If the Work includes a "NOTICE" text file as part of its
       distribution, then any Derivative Works that You distribute must
       include a readable copy of the attribution notices contained
       within such NOTICE file, excluding those notices that do not
       pertain to any part of the Derivative Works, in at least one
       of the following places: within a NOTICE text file distributed
       as part of the Derivative Works; within the Source form or
       documentation, if provided along with the Derivative Works; or,
       within a display generated by the Derivative Works, if and
       wherever such third-party notices normally appear. The contents
       of the NOTICE file are for informational purposes only and
       do not modify the License. You may add Your own attribution
       notices within Derivative Works that You distribute, alongside
       or as an addendum to the NOTICE text from the Work, provided
       that such additional attribution notices cannot be construed
       as modifying the License.

   You may add Your own copyright statement to Your modifications and
   may provide additional or different license terms and conditions
   for use, reproduction, or distribution of Your modifications, or
   for any such Derivative Works as a whole, provided Your use,
   reproduction, and distribution of the Work otherwise complies with
   the conditions stated in this License.

5. Submission of Contributions. Unless You explicitly state otherwise,
   any Contribution intentionally submitted for inclusion in the Work
   by You to the Licensor shall be under the terms and conditions of
   this License, without any additional terms or conditions.
   Notwithstanding the above, nothing herein shall supersede or modify
   the terms of any separate license agreement you may have executed
   with Licensor regarding such Contributions.

6. Trademarks. This License does not grant permission to use the trade
   names, trademarks, service marks, or product names of the Licensor,
   except as required for reasonable and customary use in describing the
   origin of the Work and reproducing the content of the NOTICE file.

7. Disclaimer of Warranty. Unless required by applicable law or
   agreed to in writing, Licensor provides the Work (and each
   Contributor provides its Contributions) on an "AS IS" BASIS,
   WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or
   implied, including, without limitation, any warranties or conditions
   of TITLE, NON-INFRINGEMENT, MERCHANTABILITY, or FITNESS FOR A
   PARTICULAR PURPOSE. You are solely responsible for determining the
   appropriateness of using or redistributing the Work and assume any
   risks associated with Your exercise of permissions under this License.

8. Limitation of Liability. In no event and under no legal theory,
   whether in tort (including negligence), contract, or otherwise,
   unless required by applicable law (such as deliberate and grossly
   negligent acts) or agreed to in writing, shall any Contributor be
   liable to You for damages, including any direct, indirect, special,
   incidental, or consequential damages of any character arising as a
   result of this License or out of the use or inability to use the
   Work (including but not limited to damages for loss of goodwill,
   work stoppage, computer failure or malfunction, or any and all
   other commercial damages or losses), even if such Contributor
   has been advised of the possibility of such damages.

9. Accepting Warranty or Additional Liability. While redistributing
   the Work or Derivative Works thereof, You may choose to offer,
   and charge a fee for, acceptance of support, warranty, indemnity,
   or other liability obligations and/or rights consistent with this
   License. However, in accepting such obligations, You may act only
   on Your own behalf and on Your sole responsibility, not on behalf
   of any other Contributor, and only if You agree to indemnify,
   defend, and hold each Contributor harmless for any liability
   incurred by, or claims asserted against, such Contributor by reason
   of your accepting any such warranty or additional liability.

END OF TERMS AND CONDITIONS

APPENDIX: How to apply the Apache License to your work.

   To apply the Apache License to your work, attach the following
   boilerplate notice, with the fields enclosed by brackets "[]"
   replaced with your own identifying information. (Don't include
   the brackets!)  The text should be enclosed in the appropriate
   comment syntax for the file format. We also recommend that a
   file or class name and description of purpose be included on the
   same "printed page" as the copyright notice for easier
   identification within third-party archives.

Copyright [yyyy] [name of copyright owner]

Licensed under the Apache License, Version 2.0 (the "License");
you may not use this file except in compliance with the License.
You may obtain a copy of the License at

	http://www.apache.org/licenses/LICENSE-2.0

Unless required by applicable law or agreed to in writing, software
distributed under the License is distributed on an "AS IS" BASIS,
WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
See the License for the specific language governing permissions and
limitations under the License.
```
