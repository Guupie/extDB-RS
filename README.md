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
- A manual benchmark milestone (old vs new `.dll`: `1:`/`2:`/`0:`
  throughput/latency at matched worker counts, using `extdb3-test`)
  is tracked in the plan; no absolute target numbers are invented —
  acceptance is ≥ old throughput on the same DB/host.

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
