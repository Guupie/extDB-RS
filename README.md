# extDB-RS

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
  interleaved A/B measurements on the bench host showed pinning cost
  throughput at both the old 32-worker config and the current
  16-worker auto (round 3 below: −24% async `SELECT 1`, −11% table
  rows) — a woken worker must wait for its pinned CPU instead of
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
  than OS-scheduler placement (see the round-2 numbers below).
  Per-connection packet buffers start at 8 KiB (vendored
  `mysql_common` patch; they grow on demand and shrink back after
  oversized packets), column definitions no longer copy their name
  strings, and the crate's global packet-buffer pool caps spare
  capacity at 256 KiB per buffer.

### Measured: extDB3 1.033 (C++) vs extDB-RS 0.4 (Rust), 12 Dec 2026

Head-to-head on a Ryzen 7 9800X3D (8 cores / 16 threads, Windows 11)
against MySQL 8.4.13 on the LAN (<1 ms RTT). Binaries: stock
`extDB3_x64.dll` reporting version **1.033** (1,575,936 B, plus
`tbbmalloc_x64.dll`) vs a release `extdb3.dll` of extDB-RS (2,597,888 B).
Identical C harness (`scripts/bench/`, loads each DLL by path and drives
the real SQF wire protocol from one client thread, fresh process per
run): sync `0:` ×3,000, async `2:` `SELECT 1` ×30,000 and async `2:`
`SELECT * FROM gangs LIMIT 3` ×10,000 (3 mixed-type rows, ~0.5 KiB
result), window 512, after warmup; **median of 3 reps**, zero errors in
every run. RAM is the bench process's sampled peak (identical harness
baseline included: ~10 MiB working set after init). Reproduce with:

```powershell
cargo build --release
./scripts/bench/run-bench.ps1 -Config <your extdb3-conf.ini> -OldDll <old extDB3_x64.dll>
python scripts/bench/aggregate.py <outdir>
```

Note on thread counts: the classic extDB3 auto cap is 6, but this 1.033
rebuild logs "The worker threads limitation was removed" and its auto
(`Threads = 0`) actually lands on the logical CPU count (**16**) — so
6 is benchmarked explicitly below ("old cap"), alongside auto.
extDB-RS auto **at bench time** was 2 × logical CPUs (**32**); it has
since been corrected to 1 × logical CPUs (**16** on this host), because
the round-1 numbers below show 32 bought nothing over an explicit 16
(`SELECT 1` identical, table rows worse) at double the pooled
connections per database. The `auto (32)` rows below are therefore
historical — read the explicit `new | 16` row as today's auto. Actual
worker counts were verified from each run's log
(`scripts/bench/aggregate.py` parses "Setting up N Worker Threads").

**Throughput (queries/sec, median of 3)**

| DLL | Workers | SYNC `SELECT 1` | ASYNC `SELECT 1` | ASYNC table rows |
| --- | --- | --- | --- | --- |
| old | 1 | 11,534 | 11,660 | 4,692 |
| old | 6 (classic cap) | 11,053 | 64,035 | 10,268 |
| old | auto (16 actual) | 10,380 | 132,585 | 9,965 |
| old | 32 | 9,332 | 131,403 | 9,887 |
| new | 1 | 11,977 | 12,190 | 7,883 |
| new | 6 | 11,976 | 55,175 | 40,112 |
| new | 16 | 11,984 | 88,048 | 66,497 |
| new | auto (32) | 11,579 | 88,034 | 57,288 |

**RAM (peak of bench process, MiB, median of 3)**

| DLL | Workers | Peak working set | Peak private |
| --- | --- | --- | --- |
| old | 1 | 11.4 | 2.3 |
| old | 6 (classic cap) | 13.5 | 4.5 |
| old | auto (16 actual) | 17.8 | 8.7 |
| old | 32 | 23.8 | 14.8 |
| new | 1 | 6.3 | 1.2 |
| new | 6 | 7.3 | 2.2 |
| new | 16 | 9.1 | 4.0 |
| new | auto (32) | 11.1 | 6.0 |

Reading the results:

- **1 thread, matched:** parity on trivial queries (sync and async
  `SELECT 1` within ~5%); new leads on real table rows by 1.7×
  (7,883 vs 4,692 qps) at half the private RAM (1.2 vs 2.3 MiB).
- **Old cap (6) vs new all-threads (then-auto = 32):** new won both
  workloads — `SELECT 1`: 88,034 vs 64,035 qps (1.4×); table rows:
  57,288 vs 10,268 qps (5.6×). At today's auto (16) the explicit-16 row
  is the relevant comparison: 88,048 qps `SELECT 1` / 66,497 qps table
  rows at 4.0 MiB private — i.e. no throughput loss vs 32, less RAM.
- **Scaling:** both scale `SELECT 1` with workers; old retains a lead
  at 16–32 workers on this overhead-only query (132k vs 88k qps,
  ~1.5×), while for table rows old plateaus at ~10k qps from 6 workers
  up and new reaches 40–66k qps (4–6.7×). Real Arma queries (small
  rows, formatting work) land between the two workloads, closer to the
  table end.
- **Sync (`0:`) is thread-count independent** in both (overflow
  connection on the calling thread): ~11.6–12.0k qps new vs
  ~9.3–11.5k old, i.e. ≈85 vs ≈90 µs/query including LAN round-trip.
- **RAM grows linearly with workers** in both (each pool retains one
  connection per worker): ≈0.40 MiB private per worker for old vs
  ≈0.16 MiB for new. At the then-auto defaults that was 8.7 MiB private
  (old, 16 workers) vs 6.0 MiB (new, 32 workers); at matched 16 workers
  it's 8.7 vs 4.0 MiB, and matched at 32 workers, new uses 6.0 vs old
  14.8 MiB. Remember each `[Database]`
  section multiplies pooled connections (see the `max_connections`
  warning under Configuration).

#### Round 2 (same day, interleaved A/B in one session)

Isolated A/B pairs (median of 3, variants interleaved rep-by-rep so
server-state drift hits both sides equally):

- **Affinity on → off** (32 workers): async `SELECT 1` 91,343 → 120,978
  qps (+32% from unpinning); table rows 97,300 → 116,084 (+19%). At 16
  workers: 90,516 → 114,342 (+26%). Pinning is opt-in (`Thread Affinity`
  defaults off).
- **Packet buffers 64 KiB → 8 KiB** (32 workers, affinity off):
  throughput unchanged (106,685 → 106,828 qps `SELECT 1`), peak
  private 6.74 → 4.31 MiB (−36%).

Final head-to-head after all round-2 changes (median of 3,
interleaved; same harness/server):

| DLL | Workers | SYNC `SELECT 1` | ASYNC `SELECT 1` | ASYNC table rows | Peak private |
| --- | --- | --- | --- | --- | --- |
| old | 32 | 9,816 | 134,847 | 9,663 | 14.85 MiB |
| old | auto (16) | 10,041 | 132,395 | 9,655 | 8.62 MiB |
| new | 32 | 11,797 | 120,414 | 108,499 | 4.16 MiB |
| new | auto (32) | 12,062 | 122,757 | 85,666 | 4.45 MiB |

So in round-2 state: sync +20% vs old, `SELECT 1` async within ~10%
of old at matched workers (was ~33% behind in round 1), table rows
~9–11× old, and peak private RAM at the then-auto defaults 4.45 vs
8.62 MiB (old auto; new auto is 16 workers since the formula fix
above, so compare the explicit-16 row for current-default RAM). Per-worker private-RAM slope is now ≈0.11 MiB (was
≈0.16). Round-2 changes: affinity default off; framed buffers start
at 8 KiB and shrink back after oversized packets; vendored
`mysql_common` no longer copies column-definition name strings
(≤5 allocations + an `Arc` per column per query — only
`column_type`/`flags` are read); the `mysql` crate's global
packet-buffer pool spare-capacity capped at 256 KiB via
`RUST_MYSQL_BUFFER_SIZE_CAP` (set in-process unless the user set it);
FxHash-style hasher for the sharded results store (poll path).
Absolute qps moved around between sessions when the LAN MySQL host
was loaded (both DLLs together); within-session interleaved deltas
above are the reliable signal.

#### Round 3 (same day, 16 logical workers only)

Re-bench with **no explicit counts and no 32-worker configs**:
`Thread(s)=0` (auto) for both DLLs — 16 workers log-verified in every
run on the 9800X3D — with the new DLL run under explicit
`Thread Affinity = false` vs `true`. Median of 10 interleaved reps
(two sessions × 5 reps, config order reversed on even reps, zero
errors in all 30 runs):

| DLL | Workers | SYNC `SELECT 1` | ASYNC `SELECT 1` | ASYNC table rows | Peak private |
| --- | --- | --- | --- | --- | --- |
| old | auto (16) | 9,878 | 131,770 | 9,943 | 8.6 MiB |
| new, affinity off | auto (16) | 11,679 | 117,382 | 92,778 | 3.4 MiB |
| new, affinity on | auto (16) | 12,098 | 89,058 | 82,490 | 3.5 MiB |

At matched 16 workers: sync +18% vs old, async `SELECT 1` within ~11%
of old, table rows 9.3× old, peak private 3.4 vs 8.6 MiB.

**Pinning does not help at 16 workers** — the candidate default
(`Thread Affinity = true`) was therefore rejected and the default
stays off: pinned vs unpinned is −24% on async `SELECT 1` and −11% on
table rows (median of 10). Per-rep, pinned was slower on `SELECT 1`
in 10/10 reps with non-overlapping ranges (pinned max 99,738 qps <
unpinned min 114,887 qps) and on table rows in 9/10 reps. Sync is
unaffected either way (+3.6% median, noise — the calling thread is
never pinned). This also settles the round-2 bullet above: the lower
left-hand figure was the pinned one.

These numbers reflect two fixes made after the first measurement
round, when extDB-RS plateaued at ~22k qps on `SELECT 1` with
≈4.1 MiB/worker RAM slope: (1) a vendored patch to `mysql_common`
(`vendor/mysql_common`, applied via `[patch.crates-io]`) starting each
connection's framed in/out buffers at 64 KiB (8 KiB since round 2)
instead of upstream's
2 × 4 MiB preallocation — receiving into a 4 MiB spare buffer measured
several-fold longer recv waits under concurrency (A/B-verified inside
the framing layer: ~1,150 µs vs ~225 µs average recv at 32 threads),
and the preallocation dominated per-connection RAM; buffers grow on
demand as before. (2) Dispatch-glue hardening in `src/ext.rs`: a
batch-draining MPMC job queue (replacing a `Mutex<Receiver>` gate),
sharded per-job result cells (replacing one global results mutex),
and the protocol resolved once at submit time and carried in the job
(submit-only throughput measured at ~2.8M qps through the same
harness). Building this repo includes both fixes; the reproduction
commands above pick them up automatically.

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
