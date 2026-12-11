/* extDB-RS — based on extDB3 (Torndeco) */
//! Raw SQL protocol (port of `protocols/sql.cpp`).
//!
//! Init options are `-`-separated, case-insensitive: `TEXT` (mode 1,
//! `"`-quote strings), `TEXT2` (mode 2, `'`-quote), `NULL`
//! (NULL → `objNull`, else `""`). Result `[1,[[...],...]]`; multi-result
//! sets are merged into one row list.

use super::Protocol;
use crate::db;
use crate::format::{format_sql_cell, RowWriter};
use crate::pool::DatabasePool;
use std::sync::Arc;

pub struct SqlProtocol {
    pool: Arc<DatabasePool>,
    string_mode: u8,
    null_obj: bool,
}

impl SqlProtocol {
    pub fn new(pool: Arc<DatabasePool>, init_options: &str) -> SqlProtocol {
        let mut string_mode = 0u8;
        let mut null_obj = false;
        for token in init_options.split('-') {
            if token.eq_ignore_ascii_case("TEXT") {
                string_mode = 1;
            } else if token.eq_ignore_ascii_case("TEXT2") {
                string_mode = 2;
            } else if token.eq_ignore_ascii_case("NULL") {
                null_obj = true;
            }
        }
        SqlProtocol {
            pool,
            string_mode,
            null_obj,
        }
    }
}

impl Protocol for SqlProtocol {
    fn call(&self, input: &[u8], async_: bool) -> Vec<u8> {
        let sql = String::from_utf8_lossy(input).into_owned();
        let mut checkout = match self.pool.checkout(!async_) {
            Ok(c) => c,
            Err(e) => return e.error_string().to_vec(),
        };
        let mut out: Vec<u8> = b"[1,[".to_vec();
        let string_mode = self.string_mode;
        let null_obj = self.null_obj;
        let result = {
            let mut writer = RowWriter::new(&mut out);
            db::text_query(checkout.conn(), &sql, |cols, vals| {
                let fields: Vec<Vec<u8>> = vals
                    .iter()
                    .zip(cols.iter())
                    .map(|(v, c)| format_sql_cell(*c, v, string_mode, null_obj))
                    .collect();
                writer.row(&fields);
                Ok(())
            })
        };
        match result {
            Ok(_) => {
                out.extend_from_slice(b"]]");
                out
            }
            Err(e) => {
                if e.discard {
                    checkout.mark_bad();
                }
                e.error_string().to_vec()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::DbConfig;
    use crate::pool::DatabasePool;
    use std::sync::Mutex;

    #[test]
    fn init_option_parsing() {
        let pool = Arc::new(DatabasePool::new(
            DbConfig {
                ip: "127.0.0.1".into(),
                port: 1,
                username: "u".into(),
                password: "p".into(),
                database: "d".into(),
            },
            1,
            Arc::new(Mutex::new(64)),
        ));
        let p = SqlProtocol::new(pool.clone(), "TEXT-NULL");
        assert_eq!(p.string_mode, 1);
        assert!(p.null_obj);
        let p = SqlProtocol::new(pool.clone(), "text2");
        assert_eq!(p.string_mode, 2);
        assert!(!p.null_obj);
        let p = SqlProtocol::new(pool, "");
        assert_eq!(p.string_mode, 0);
        assert!(!p.null_obj);
    }
}
