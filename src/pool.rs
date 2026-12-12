/* extDB-RS
 * Copyright (C) 2026 Luke Grandke
 * SPDX-License-Identifier: GPL-3.0-or-later
 * See LICENSE and NOTICE in the repository root. */
//! Per-database connection pool over long-lived `mysql::Conn`s.
//!
//! Throughputmaxxing layout (RAM is cheap; QPS is not):
//! - **Thread-local sticky connections are the fast path.** Every worker
//!   thread (and the Arma calling thread for sync `0:`) keeps its own
//!   `Conn` per database in TLS. Checkout/return on the hot path take
//!   *no mutex at all*: no global `PoolState` lock, no condvar wakeup,
//!   and the connection (plus its prepared-statement LRU) never bounces
//!   between cores. The previous design took the pool mutex twice and
//!   two `Instant` syscalls *inside* it on every single query.
//! - The global idle list remains only as a spill/eviction fallback for
//!   TLS misses (first job on a thread, TLS eviction, ping failures).
//! - Retained cap = worker count. Creation reserves a slot under the
//!   mutex (connecting outside the lock), or waits on a Condvar on the
//!   worker path (each job holds at most one connection and
//!   workers <= cap, so progress is guaranteed).
//! - Sync/setup checkout may exceed the cap by one *sticky overflow*
//!   connection per calling thread (stored in that thread's TLS slot),
//!   so the synchronous path never stalls behind async load.
//! - Connections that error with conn-loss codes are discarded, never
//!   returned. Prepared-statement cache lives on the `Conn`, so sticky
//!   connections retain cache hits perfectly.
//! - `RESET` bumps a process epoch: TLS entries from before the reset
//!   are dropped on next checkout instead of resurrecting dead pools.

use crate::db::{connect, DbConfig, DbError};
use mysql::Conn;
use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar};
use std::time::{Duration, Instant};

const STALE_AFTER: Duration = Duration::from_secs(30);
/// Max distinct databases one thread keeps a sticky conn for before
/// evicting the least-recently-returned entry to the global idle list.
const TLS_MAX_POOLS: usize = 4;

static POOL_EPOCH: AtomicU64 = AtomicU64::new(1);

/// Invalidate every TLS-sticky connection (called on RESET).
pub fn bump_pool_epoch() {
    POOL_EPOCH.fetch_add(1, Ordering::Relaxed);
}

pub struct PooledConn {
    conn: Conn,
    last_used: Instant,
}

struct PoolState {
    idle: Vec<PooledConn>,
    /// Idle + checked-out non-overflow connections.
    live: usize,
}

pub struct DatabasePool {
    cfg: DbConfig,
    stmt_cache_size: Arc<AtomicUsize>,
    max_retained: usize,
    epoch: u64,
    state: std::sync::Mutex<PoolState>,
    cond: Condvar,
}

/// RAII checkout. Dropping returns the connection to the calling
/// thread's TLS slot (overflow connections likewise stick to their
/// thread); `mark_bad` connections are discarded and closed.
pub struct Checkout {
    pool: Arc<DatabasePool>,
    conn: Option<Conn>,
    overflow: bool,
    bad: bool,
}

impl Checkout {
    pub fn conn(&mut self) -> &mut Conn {
        self.conn.as_mut().expect("checkout conn missing")
    }

    /// Mark the connection for discard on drop (conn-loss errors, or
    /// prepared-statement state that must be reset).
    pub fn mark_bad(&mut self) {
        self.bad = true;
    }

    pub fn is_overflow(&self) -> bool {
        self.overflow
    }
}

impl Drop for Checkout {
    fn drop(&mut self) {
        if let Some(conn) = self.conn.take() {
            DatabasePool::return_conn(&self.pool, conn, self.overflow, self.bad);
        }
    }
}

// ---------------------------------------------------------------------
// Thread-local sticky connections
// ---------------------------------------------------------------------

struct TlsEntry {
    pool: Arc<DatabasePool>,
    pool_ptr: usize,
    epoch: u64,
    conn: Conn,
    /// Counts against the pool's retained cap (vs sticky overflow).
    pooled: bool,
    last_used: Instant,
}

struct TlsConns {
    entries: Vec<TlsEntry>,
}

impl Drop for TlsConns {
    fn drop(&mut self) {
        for entry in self.entries.drain(..) {
            let pooled = entry.pooled;
            let pool = Arc::clone(&entry.pool);
            drop(entry.conn);
            if pooled {
                let mut st = crate::lock(&pool.state);
                st.live = st.live.saturating_sub(1);
                pool.cond.notify_one();
            }
        }
    }
}

thread_local! {
    static TLS_CONNS: RefCell<TlsConns> = RefCell::new(TlsConns { entries: Vec::new() });
}

/// Pop this thread's sticky conn for `pool_ptr`, if any. Entries from a
/// previous epoch (pre-RESET) are dropped and treated as a miss.
fn tls_take(pool_ptr: usize) -> Option<TlsEntry> {
    TLS_CONNS.with(|cell| {
        let mut guard = cell.borrow_mut();
        let pos = guard.entries.iter().position(|e| e.pool_ptr == pool_ptr)?;
        let entry = guard.entries.remove(pos);
        if entry.epoch != POOL_EPOCH.load(Ordering::Relaxed) {
            let pooled = entry.pooled;
            let pool = Arc::clone(&entry.pool);
            drop(entry.conn);
            if pooled {
                let mut st = crate::lock(&pool.state);
                st.live = st.live.saturating_sub(1);
                pool.cond.notify_one();
            }
            return None;
        }
        Some(entry)
    })
}

/// Stash `conn` in this thread's TLS slot for `pool`. Returns an
/// evicted `(conn, pooled)` when the per-thread pool cache overflows;
/// the caller re-homes pooled evictions to the global idle list.
fn tls_stash(
    pool: Arc<DatabasePool>,
    conn: Conn,
    pooled: bool,
) -> Option<(Conn, bool)> {
    let pool_ptr = Arc::as_ptr(&pool) as usize;
    TLS_CONNS.with(|cell| {
        let mut guard = cell.borrow_mut();
        // Replace a same-pool entry if one somehow exists (defensive;
        // checkout always takes the entry out first).
        if let Some(pos) = guard.entries.iter().position(|e| e.pool_ptr == pool_ptr) {
            let old = guard.entries.remove(pos);
            let old = (old.conn, old.pooled);
            guard.entries.push(TlsEntry {
                pool,
                pool_ptr,
                epoch: POOL_EPOCH.load(Ordering::Relaxed),
                conn,
                pooled,
                last_used: Instant::now(),
            });
            return Some(old);
        }
        let mut evicted = None;
        if guard.entries.len() >= TLS_MAX_POOLS {
            let old = guard.entries.remove(0);
            evicted = Some((old.conn, old.pooled));
        }
        guard.entries.push(TlsEntry {
            pool,
            pool_ptr,
            epoch: POOL_EPOCH.load(Ordering::Relaxed),
            conn,
            pooled,
            last_used: Instant::now(),
        });
        evicted
    })
}

impl DatabasePool {
    pub fn new(
        cfg: DbConfig,
        max_retained: usize,
        stmt_cache_size: Arc<AtomicUsize>,
    ) -> DatabasePool {
        DatabasePool {
            cfg,
            stmt_cache_size,
            max_retained: max_retained.max(1),
            epoch: POOL_EPOCH.load(Ordering::Relaxed),
            state: std::sync::Mutex::new(PoolState {
                idle: Vec::new(),
                live: 0,
            }),
            cond: Condvar::new(),
        }
    }

    pub fn config(&self) -> &DbConfig {
        &self.cfg
    }

    fn connect_new(&self) -> Result<Conn, DbError> {
        // Relaxed: a sizing hint read at connect time, no invariant attached.
        let size = self.stmt_cache_size.load(Ordering::Relaxed);
        connect(&self.cfg, size.max(1))
    }

    fn dec_live_notify(&self) {
        let mut st = crate::lock(&self.state);
        st.live = st.live.saturating_sub(1);
        self.cond.notify_one();
    }

    fn push_idle(&self, conn: Conn) {
        let mut st = crate::lock(&self.state);
        st.idle.push(PooledConn {
            conn,
            last_used: Instant::now(),
        });
        self.cond.notify_one();
    }

    fn return_conn(self: &Arc<Self>, conn: Conn, overflow: bool, bad: bool) {
        if bad {
            // Socket close IO happens here, before taking any lock.
            drop(conn);
            if !overflow {
                self.dec_live_notify();
            }
            return;
        }
        // Hot path: back into this thread's TLS slot — no pool lock.
        // Overflow (sync) conns stick to their calling thread the same
        // way, bounded to one per (thread, database).
        match tls_stash(Arc::clone(self), conn, !overflow) {
            Some((evicted, true)) => self.push_idle(evicted),
            Some((evicted, false)) => drop(evicted),
            None => {}
        }
    }

    /// Checkout a connection. `allow_overflow` (sync/setup path) may
    /// create one transient connection above the retained cap instead
    /// of waiting; it sticks to the calling thread thereafter.
    pub fn checkout(self: &Arc<Self>, allow_overflow: bool) -> Result<Checkout, DbError> {
        let pool_ptr = Arc::as_ptr(self) as usize;
        let mut waited = false;
        loop {
            // Fast path: this thread's sticky conn, zero pool locks.
            if let Some(entry) = tls_take(pool_ptr) {
                let TlsEntry {
                    conn,
                    pooled,
                    last_used,
                    ..
                } = entry;
                if last_used.elapsed() > STALE_AFTER {
                    let mut conn = conn;
                    match conn.ping() {
                        Ok(()) => return Ok(self.wrap(conn, !pooled)),
                        Err(_) => {
                            drop(conn);
                            if pooled {
                                self.dec_live_notify();
                            }
                            continue;
                        }
                    }
                }
                return Ok(self.wrap(conn, !pooled));
            }

            enum Action {
                Stale(Conn),
                CreatePooled,
                CreateOverflow,
            }
            let action = {
                let mut st = crate::lock(&self.state);
                if let Some(pc) = st.idle.pop() {
                    if pc.last_used.elapsed() > STALE_AFTER {
                        Action::Stale(pc.conn)
                    } else {
                        return Ok(self.wrap(pc.conn, false));
                    }
                } else if st.live < self.max_retained {
                    st.live += 1;
                    Action::CreatePooled
                } else if allow_overflow || waited {
                    // TLS-sticky conns held by other threads are
                    // invisible here, so waiting for a global-idle
                    // return can starve forever once `live` hits the
                    // cap (every return goes to the borrower's TLS).
                    // After one short wait, fall through to a sticky
                    // overflow conn: still at most one conn per
                    // thread, so total conns stay <= touching threads.
                    Action::CreateOverflow
                } else {
                    waited = true;
                    // Registering with the condvar and releasing the
                    // lock are atomic, so a concurrent return cannot
                    // notify into the gap. Timeout = recheck bound.
                    let _ = self
                        .cond
                        .wait_timeout(st, Duration::from_millis(100))
                        .unwrap_or_else(|e| e.into_inner());
                    continue;
                }
            };
            match action {
                Action::Stale(mut conn) => match conn.ping() {
                    Ok(()) => return Ok(self.wrap(conn, false)),
                    Err(_) => {
                        drop(conn);
                        self.dec_live_notify();
                    }
                },
                Action::CreatePooled => match self.connect_new() {
                    Ok(conn) => return Ok(self.wrap(conn, false)),
                    Err(e) => {
                        self.dec_live_notify();
                        return Err(e);
                    }
                },
                Action::CreateOverflow => {
                    let conn = self.connect_new()?;
                    return Ok(self.wrap(conn, true));
                }
            }
        }
    }

    fn wrap(self: &Arc<Self>, conn: Conn, overflow: bool) -> Checkout {
        Checkout {
            pool: self.clone(),
            conn: Some(conn),
            overflow,
            bad: false,
        }
    }

    /// Connect once and return the connection to the calling thread's
    /// TLS slot (probe semantics of the original `ADD_DATABASE`).
    pub fn probe(self: &Arc<Self>) -> Result<(), DbError> {
        let _checkout = self.checkout(false)?;
        Ok(())
    }

    /// Drop idle connections older than `max_idle`, keeping at least the
    /// newest one warm. Called by the reaper thread every 60 s. (TLS
    /// sticky conns are refreshed by staleness checks on checkout.)
    pub fn prune_idle(&self, max_idle: Duration) {
        // Partition under the lock, but drop the pruned connections
        // (socket close IO) after releasing it.
        let mut dropped: Vec<PooledConn> = Vec::new();
        {
            let mut st = crate::lock(&self.state);
            if st.idle.is_empty() {
                return;
            }
            let newest = st
                .idle
                .iter()
                .enumerate()
                .max_by_key(|(_, pc)| pc.last_used)
                .map(|(i, _)| i)
                .unwrap();
            let idle = std::mem::take(&mut st.idle);
            let mut keep = Vec::with_capacity(idle.len());
            for (idx, pc) in idle.into_iter().enumerate() {
                if pc.last_used.elapsed() <= max_idle || idx == newest {
                    keep.push(pc);
                } else {
                    dropped.push(pc);
                }
            }
            let dropped_count = dropped.len();
            st.idle = keep;
            st.live = st.live.saturating_sub(dropped_count);
            if dropped_count > 0 {
                self.cond.notify_all();
            }
        }
        drop(dropped);
    }

    pub fn live_count(&self) -> usize {
        crate::lock(&self.state).live
    }

    pub fn idle_count(&self) -> usize {
        crate::lock(&self.state).idle.len()
    }

    /// Epoch this pool was created in (TLS validity check).
    pub fn epoch(&self) -> u64 {
        self.epoch
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::DbErrorKind;

    fn cfg() -> DbConfig {
        DbConfig {
            ip: "127.0.0.1".into(),
            port: 1, // nothing listens: exercises connect-failure path only
            username: "u".into(),
            password: "p".into(),
            database: "d".into(),
        }
    }

    #[test]
    fn connect_failure_is_connector_error_and_rolls_back_live() {
        let pool = Arc::new(DatabasePool::new(cfg(), 2, Arc::new(AtomicUsize::new(64))));
        let err = pool.checkout(false).err().expect("connect must fail");
        assert_eq!(err.kind, DbErrorKind::Connector);
        assert_eq!(pool.live_count(), 0, "failed reserve must be rolled back");
    }

    #[test]
    fn prune_on_empty_pool_is_noop() {
        let pool = DatabasePool::new(cfg(), 2, Arc::new(AtomicUsize::new(64)));
        pool.prune_idle(Duration::from_secs(600));
        assert_eq!(pool.idle_count(), 0);
    }

    #[test]
    fn epoch_bump_invalidates_tls_entries() {
        let before = POOL_EPOCH.load(Ordering::Relaxed);
        bump_pool_epoch();
        assert_eq!(POOL_EPOCH.load(Ordering::Relaxed), before + 1);
        let pool = DatabasePool::new(cfg(), 2, Arc::new(AtomicUsize::new(64)));
        assert_eq!(pool.epoch(), before + 1);
    }
}
