/* extDB-RS — based on extDB3 (Torndeco) */
//! LOG protocol (port of `protocols/log.cpp`): writes the input line to a
//! logger, returns `[1]`.

use super::Protocol;
use crate::logger::Logger;
use std::sync::Arc;

pub struct LogProtocol {
    logger: Arc<Logger>,
}

impl LogProtocol {
    pub fn new(logger: Arc<Logger>) -> LogProtocol {
        LogProtocol { logger }
    }
}

impl Protocol for LogProtocol {
    fn call(&self, input: &[u8], _async_: bool) -> Vec<u8> {
        self.logger.log(input);
        b"[1]".to_vec()
    }
}
