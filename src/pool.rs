/* extDB-RS
 * Copyright (C) 2026 Luke Grandke
 * SPDX-License-Identifier: GPL-3.0-or-later
 * See LICENSE and NOTICE in the repository root. */
//! Per-database connection pool over long-lived `mysql::Conn`s.
//!
//! - Retained cap = worker count. Checkout pops idle (ping-validated when
//!   idle > 30 s), else creates below cap (connecting outside the lock),
//!   else waits on a Condvar (worker path; progress is guaranteed because
//!   each job holds at most one connection and workers ≤ cap).
//! - Sync/setup checkout may exceed the cap by one transient overflow
//!   connection, closed on return — the synchronous path never stalls
//!   behind async load. This and explicit ini thread counts are the only
//!   beyond-cap cases.
//! - Connections that error with conn-loss codes are discarded, never
//!   returned. Prepared-statement cache lives on the `Conn`, so retaining
//!   connections retains cache hits.

use crate::db::{connect, DbConfig, DbError};
use mysql::Conn;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar};
use std::time::{Duration, Instant};

const STALE_AFTER: Duration = Duration::from_secs(30);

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
    state: std::sync::Mutex<PoolState>,
    cond: Condvar,
}

/// RAII checkout. Dropping returns the connection to the pool (overflow
/// connections are closed instead; `mark_bad` connections are discarded).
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
            self.pool.return_conn(conn, self.overflow, self.bad);
        }
    }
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

    fn return_conn(&self, conn: Conn, overflow: bool, bad: bool) {
        if bad || overflow {
            // Socket close IO happens here, before taking the lock.
            drop(conn);
            if !overflow {
                let mut st = crate::lock(&self.state);
                st.live = st.live.saturating_sub(1);
                self.cond.notify_one();
            }
            return;
        }
        let mut st = crate::lock(&self.state);
        st.idle.push(PooledConn {
            conn,
            last_used: Instant::now(),
        });
        self.cond.notify_one();
    }

    /// Checkout a connection. `allow_overflow` (sync/setup path) may create
    /// one transient connection above the retained cap instead of waiting.
    pub fn checkout(self: &Arc<Self>, allow_overflow: bool) -> Result<Checkout, DbError> {
        enum Action {
            Stale(Conn),
            CreatePooled,
            CreateOverflow,
        }
        loop {
            let action = {
                let mut st = crate::lock(&self.state);
                if let Some(pc) = st.idle.pop() {
                    if pc.last_used.elapsed() > STALE_AFTER {
                        // Ping-validated below, outside the lock.
                        Action::Stale(pc.conn)
                    } else {
                        return Ok(self.wrap(pc.conn, false));
                    }
                } else if st.live < self.max_retained {
                    st.live += 1;
                    Action::CreatePooled
                } else if allow_overflow {
                    Action::CreateOverflow
                } else {
                    // Wait on the guard we already hold: registering with
                    // the condvar and releasing the lock are atomic, so a
                    // concurrent return_conn cannot notify into the gap
                    // (the previous drop-then-relock pattern could lose the
                    // wakeup and stall for the full timeout). The timeout
                    // remains as a spurious-wakeup recheck bound.
                    let _ = self
                        .cond
                        .wait_timeout(st, Duration::from_secs(5))
                        .unwrap_or_else(|e| e.into_inner());
                    continue;
                }
            };
            match action {
                Action::Stale(mut conn) => match conn.ping() {
                    Ok(()) => return Ok(self.wrap(conn, false)),
                    Err(_) => {
                        drop(conn);
                        let mut st = crate::lock(&self.state);
                        st.live = st.live.saturating_sub(1);
                        self.cond.notify_one();
                    }
                },
                Action::CreatePooled => match self.connect_new() {
                    Ok(conn) => return Ok(self.wrap(conn, false)),
                    Err(e) => {
                        let mut st = crate::lock(&self.state);
                        st.live = st.live.saturating_sub(1);
                        self.cond.notify_one();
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

    /// Connect once and return the connection to idle (probe semantics of
    /// the original `ADD_DATABASE`).
    pub fn probe(self: &Arc<Self>) -> Result<(), DbError> {
        let _checkout = self.checkout(false)?;
        Ok(())
    }

    /// Drop idle connections older than `max_idle`, keeping at least the
    /// newest one warm. Called by the reaper thread every 60 s.
    pub fn prune_idle(&self, max_idle: Duration) {
        // Partition under the lock, but drop the pruned connections (socket
        // close IO) after releasing it.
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
}
