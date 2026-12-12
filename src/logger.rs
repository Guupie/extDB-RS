/* extDB-RS
 * Copyright (C) 2026 Luke Grandke
 * SPDX-License-Identifier: GPL-3.0-or-later
 * See LICENSE and NOTICE in the repository root. */
//! Rotating file logger matching the original spdlog layout:
//! `<logs>/<Y>/<M>/<D>/<H>-<M>-<S>` base file, 100 MiB × 3 files
//! (base, `.1`, `.2`). `Log.Flush=true` flushes after every record
//! (original default, kept for compatibility).

use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const MAX_BYTES: u64 = 100 * 1024 * 1024;
pub const MAX_FILES: usize = 3;

struct RotatingWriter {
    file: Option<BufWriter<File>>,
    base: PathBuf,
    size: u64,
    max_bytes: u64,
    max_files: usize,
}

impl RotatingWriter {
    fn open(base: &Path, max_bytes: u64, max_files: usize) -> RotatingWriter {
        if let Some(parent) = base.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let (file, size) = open_append(base);
        RotatingWriter {
            file: file.map(BufWriter::new),
            base: base.to_path_buf(),
            size,
            max_bytes,
            max_files,
        }
    }

    fn rotate(&mut self) {
        self.file = None;
        // Shift backups keeping `max_files` total (base + .1 + .2 for 3):
        // drop the oldest backup, then .1 -> .2, base -> .1 (spdlog naming).
        if self.max_files >= 2 {
            let oldest = numbered(&self.base, self.max_files - 1);
            let _ = std::fs::remove_file(&oldest);
            for i in (1..self.max_files - 1).rev() {
                let src = numbered(&self.base, i);
                let dst = numbered(&self.base, i + 1);
                if src.exists() {
                    let _ = std::fs::rename(&src, &dst);
                }
            }
            let _ = std::fs::rename(&self.base, numbered(&self.base, 1));
        }
        let (file, size) = open_fresh(&self.base);
        self.file = file.map(BufWriter::new);
        self.size = size;
    }

    fn write_line(&mut self, parts: &[&[u8]], flush: bool) {
        let total_len: u64 = parts.iter().map(|p| p.len() as u64).sum();
        if self.file.is_none() {
            // Retry opening lazily (e.g. directory created after startup).
            if let Some(parent) = self.base.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let (file, size) = open_append(&self.base);
            self.file = file.map(BufWriter::new);
            self.size = size;
        }
        if self.size > 0 && self.size + total_len > self.max_bytes {
            self.rotate();
        }
        let Some(w) = self.file.as_mut() else { return };
        for part in parts {
            let _ = w.write_all(part);
        }
        self.size += total_len;
        if flush {
            let _ = w.flush();
        }
    }

    fn flush(&mut self) {
        if let Some(w) = self.file.as_mut() {
            let _ = w.flush();
        }
    }
}

fn numbered(base: &Path, n: usize) -> PathBuf {
    let mut s = base.as_os_str().to_owned();
    s.push(format!(".{n}"));
    PathBuf::from(s)
}

fn open_append(path: &Path) -> (Option<File>, u64) {
    match OpenOptions::new().create(true).append(true).open(path) {
        Ok(f) => {
            let size = f.metadata().map(|m| m.len()).unwrap_or(0);
            (Some(f), size)
        }
        Err(_) => (None, 0),
    }
}

fn open_fresh(path: &Path) -> (Option<File>, u64) {
    match OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(path)
    {
        Ok(f) => (Some(f), 0),
        Err(_) => (None, 0),
    }
}

/// Thread-safe rotating logger. All IO errors are swallowed: logging must
/// never break the extension call path.
pub struct Logger {
    writer: Mutex<RotatingWriter>,
    flush: bool,
    path: PathBuf,
}

impl Logger {
    pub fn new(base_path: &Path, flush: bool) -> Logger {
        Logger::with_limits(base_path, flush, MAX_BYTES, MAX_FILES)
    }

    pub fn with_limits(base_path: &Path, flush: bool, max_bytes: u64, max_files: usize) -> Logger {
        Logger {
            writer: Mutex::new(RotatingWriter::open(base_path, max_bytes, max_files)),
            flush,
            path: base_path.to_path_buf(),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn log(&self, msg: &[u8]) {
        // Stack-assembled `[HH:MM:SS.mmm ±zzzz] [Thread N] ` prefix (byte-
        // identical to the previous `format!` output), written in pieces:
        // no per-line heap allocation before the locked file write.
        let mut prefix = [0u8; 64];
        let plen = timestamp_prefix(&mut prefix);
        let mut w = crate::lock(&self.writer);
        w.write_line(&[&prefix[..plen], msg, b"\n"], self.flush);
    }

    pub fn info(&self, msg: &str) {
        self.log(msg.as_bytes());
    }

    pub fn flush_now(&self) {
        crate::lock(&self.writer).flush();
    }
}

thread_local! {
    /// Numeric `ThreadId` cached per thread (parsed once from its `Debug`
    /// form); `0` is the uninitialized sentinel (real IDs start at 1).
    static THREAD_NUM: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

fn thread_num() -> u64 {
    THREAD_NUM.with(|cell| {
        let mut n = cell.get();
        if n == 0 {
            let dbg = format!("{:?}", std::thread::current().id());
            n = dbg
                .bytes()
                .filter(|b| b.is_ascii_digit())
                .fold(0u64, |acc, b| {
                    acc.wrapping_mul(10).wrapping_add((b - b'0') as u64)
                });
            if n == 0 {
                n = 1;
            }
            cell.set(n);
        }
        n
    })
}

fn push_byte(buf: &mut [u8; 64], len: &mut usize, b: u8) {
    buf[*len] = b;
    *len += 1;
}

fn push_bytes(buf: &mut [u8; 64], len: &mut usize, bytes: &[u8]) {
    buf[*len..*len + bytes.len()].copy_from_slice(bytes);
    *len += bytes.len();
}

fn push_num(buf: &mut [u8; 64], len: &mut usize, mut v: u64) {
    let mut tmp = [0u8; 20];
    let mut i = tmp.len();
    loop {
        i -= 1;
        tmp[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    push_bytes(buf, len, &tmp[i..]);
}

fn push_padded(buf: &mut [u8; 64], len: &mut usize, v: u64, width: usize) {
    let mut tmp = [0u8; 20];
    let mut i = tmp.len();
    let mut v = v;
    loop {
        i -= 1;
        tmp[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    let digits = tmp.len() - i;
    for _ in digits..width {
        push_byte(buf, len, b'0');
    }
    push_bytes(buf, len, &tmp[i..]);
}

/// Build `[HH:MM:SS.mmm ±zzzz] [Thread N] ` into `buf` (max 51 bytes for
/// any `u64` thread id), returning its length. Byte-identical to the
/// previous `now.format("%H:%M:%S%.3f %z")` + thread-debug rendering.
fn timestamp_prefix(buf: &mut [u8; 64]) -> usize {
    use chrono::Timelike;
    let now = chrono::Local::now();
    let offset_secs = now.offset().local_minus_utc();
    let mut len = 0usize;
    push_byte(buf, &mut len, b'[');
    push_padded(buf, &mut len, now.hour() as u64, 2);
    push_byte(buf, &mut len, b':');
    push_padded(buf, &mut len, now.minute() as u64, 2);
    push_byte(buf, &mut len, b':');
    push_padded(buf, &mut len, now.second() as u64, 2);
    push_byte(buf, &mut len, b'.');
    push_padded(buf, &mut len, now.timestamp_subsec_millis() as u64, 3);
    push_byte(buf, &mut len, b' ');
    push_byte(buf, &mut len, if offset_secs < 0 { b'-' } else { b'+' });
    let abs = offset_secs.unsigned_abs();
    push_padded(buf, &mut len, (abs / 3600) as u64, 2);
    push_padded(buf, &mut len, ((abs % 3600) / 60) as u64, 2);
    push_bytes(buf, &mut len, b"] [Thread ");
    push_num(buf, &mut len, thread_num());
    push_bytes(buf, &mut len, b"] ");
    len
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_base(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("extdb3rs-logger-test-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir.join("10-1-2")
    }

    #[test]
    fn writes_lines() {
        let base = temp_base("write");
        let log = Logger::new(&base, true);
        log.info("hello world");
        log.log(b"raw bytes line");
        log.flush_now();
        let content = fs::read_to_string(&base).unwrap();
        assert!(content.contains("hello world"), "content: {content}");
        assert!(content.contains("raw bytes line"));
        assert!(
            content.contains("[Thread "),
            "timestamped format: {content}"
        );
        let _ = fs::remove_dir_all(base.parent().unwrap());
    }

    #[test]
    fn rotation_keeps_three_files() {
        let base = temp_base("rotate");
        // Tiny limit: every ~200-byte line rotates.
        let log = Logger::with_limits(&base, true, 200, 3);
        for i in 0..10 {
            log.info(&format!("message number {i} with some padding padding"));
        }
        log.flush_now();
        assert!(base.exists());
        assert!(numbered(&base, 1).exists());
        assert!(numbered(&base, 2).exists());
        assert!(!numbered(&base, 3).exists());
        let newest = fs::read_to_string(&base).unwrap();
        assert!(newest.contains("message number 9"), "newest: {newest}");
        let oldest = fs::read_to_string(numbered(&base, 2)).unwrap();
        assert!(!oldest.contains("message number 9"));
        let dir = base.parent().unwrap().to_path_buf();
        let _ = fs::remove_dir_all(&dir);
    }
}
