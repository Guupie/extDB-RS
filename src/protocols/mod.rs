/* extDB-RS — based on extDB3 (Torndeco) */
//! Protocol implementations: SQL (raw), SQL_CUSTOM (ini-defined calls),
//! LOG (file logger).

pub mod log;
pub mod sql;
pub mod sql_custom;

/// A registered protocol instance. `call` runs on the calling thread for
/// mode 0 and on a worker thread for modes 1/2; `async_` distinguishes them
/// (sync calls may use an overflow connection).
pub trait Protocol: Send + Sync {
    fn call(&self, input: &[u8], async_: bool) -> Vec<u8>;
}
