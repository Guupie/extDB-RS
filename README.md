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
- Worker threads default to **2 × CPU cores** (no legacy 6/8 caps).

## Install (drop-in over an existing @extDB3)

1. Stop the server.
2. Replace the binaries in `@extDB3/`:
   - `extDB3_x64.dll` / `extDB3.dll` from `extDB3.dll` + `extDB3_x64.dll`
   - `extDB3_x64.so` / `extDB3.so` from `extDB3.so` + `extDB3_x64.so`
   (the non-`_x64` names are byte-identical copies of the 64-bit build).
3. **Keep** your existing `extdb3-conf.ini`, `sql_custom/*.ini` and
   `addons/extdb3.pbo` unchanged.
4. Start the server.

### ⚠️ `9:VERSION` returns `"0.1"` — fix your SQF version gate

extDB-RS reports version `0.1` (crate version). The bundled PBO only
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
  read (`Threads` wins). Absent/0/unparsable = auto (**2 × cores**, min 2).
  Manual values 1–256 are honoured. ⚠️ Each registered database keeps up
  to *worker-count* pooled connections: with `Thread=0` on a 32-core host
  and several `[Database]` sections, total connections can approach
  `64 × sections` — check your server's `max_connections`.
- `Main.Thread Affinity` — pin worker (and reaper) threads round-robin
  to logical CPUs so they don't migrate ("flap") between cores and lose
  cache warmth; with the default 2 × cores workers that's two workers
  per CPU. Default `true`; `false` leaves placement to the OS
  scheduler. Windows uses processor-group affinity (correct beyond 64
  logical processors), Linux uses `sched_setaffinity` over the CPUs the
  process is allowed on; other platforms just log "unpinned" and carry
  on. The synchronous path running on the Arma calling thread is never
  pinned — that thread belongs to the host process.
- `Main.Allow Reset` — enables `9:RESET`.
- `Main.Randomize Config File` — renames the ini to
  `extdb3-conf-<8 random chars>.ini` after loading (direct-next-to-library
  discovery only, as before).
- `Log.Flush` — flush the log file after every record (default on).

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
5. `9:VERSION` → `"0.1"` (see warning above).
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
  default workers = 2 × cores, pinned round-robin to logical CPUs
  (`Main.Thread Affinity`, default on) so worker threads stay put
  instead of migrating between cores.

### Measured: extDB3 1.033 (C++) vs extDB-RS 0.1 (Rust), 12 Dec 2026

Head-to-head on a Ryzen 7 9800X3D (8 cores / 16 threads, Windows 11)
against MySQL 8.4.13 on the LAN (<1 ms RTT). Binaries: stock
`extDB3_x64.dll` reporting version **1.033** (1,575,936 B, plus
`tbbmalloc_x64.dll`) vs a release `extdb3.dll` of extDB-RS (2,635,264 B).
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
(`Threads = 0`) actually lands on the logical core count (**16**) — so
6 is benchmarked explicitly below ("old cap"), alongside auto. extDB-RS
auto is 2 × logical CPUs (**32**). Actual worker counts were verified
from each run's log.

**Throughput (queries/sec, median of 3)**

| DLL | Workers | SYNC `SELECT 1` | ASYNC `SELECT 1` | ASYNC table rows |
| --- | --- | --- | --- | --- |
| old | 1 | 12,326 | 11,439 | 4,521 |
| old | 6 (classic cap) | 10,880 | 61,818 | 9,584 |
| old | auto (16 actual) | 10,024 | 128,040 | 9,830 |
| old | 32 | 9,566 | 130,269 | 10,002 |
| new | 1 | 8,310 | 9,254 | 6,635 |
| new | 6 | 8,484 | 20,898 | 23,448 |
| new | 16 | 8,550 | 21,871 | 24,366 |
| new | auto (32) | 8,224 | 22,225 | 23,198 |

**RAM (peak of bench process, MiB, median of 3)**

| DLL | Workers | Peak working set | Peak private |
| --- | --- | --- | --- |
| old | 1 | 11.3 | 2.3 |
| old | 6 (classic cap) | 13.4 | 4.4 |
| old | auto (16 actual) | 17.8 | 8.8 |
| old | 32 | 24.1 | 15.1 |
| new | 1 | 10.3 | 5.1 |
| new | 6 | 30.9 | 25.8 |
| new | 16 | 72.0 | 66.9 |
| new | auto (32) | 136.7 | 131.6 |

Reading the results (the matrix was run twice; headline rows agreed
within ~5%):

- **1 thread, matched:** close on trivial queries — old leads sync by
  1.5× and async `SELECT 1` by 1.2×; new leads on real table rows by
  1.5× (6,635 vs 4,521 qps).
- **Old cap (6) vs new all-threads (auto = 32):** old still wins
  overhead-only queries, 61,818 vs 22,225 qps on `SELECT 1` (2.8×);
  new wins row-returning queries, 23,198 vs 9,584 qps on the table
  workload (2.4×).
- **Scaling shape differs by workload.** Old scales `SELECT 1` up to
  ~130k qps at 16 workers, then plateaus; extDB-RS plateaus at
  ~21–22k qps already at 6 workers. For table rows it inverts: old
  plateaus at ~10k qps from 6 workers up, extDB-RS reaches ~23–24k qps
  at 6 workers. The old DLL reached 130k qps through this same harness
  and DB, so the ~22k `SELECT 1` plateau is in the new async path, not
  a harness or DB ceiling. Real Arma queries (small rows, formatting
  work) land between the two workloads.
- **Sync (`0:`) is thread-count independent** in both (overflow
  connection on the calling thread): ~10–12k qps old vs ~8.2–8.5k new,
  i.e. ≈95 vs ≈120 µs/query including LAN round-trip. A WAN database
  compresses that percentage gap.
- **RAM grows linearly with workers** in both (each pool retains one
  connection per worker): ≈0.4 MiB private per worker for old vs
  ≈4.1 MiB per worker for new. At the auto defaults that's 8.8 MiB
  private (old, 16 workers) vs 131.6 MiB (new, 32 workers). Until the
  per-connection footprint comes down, prefer an explicit moderate
  `Thread` (6–16) with extDB-RS — 32 workers bought no throughput over
  6–16 here — and remember each `[Database]` section multiplies pooled
  connections (see the `max_connections` warning under
  Configuration).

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
