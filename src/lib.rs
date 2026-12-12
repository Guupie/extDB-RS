/* extDB-RS
 * Copyright (C) 2026 Luke Grandke
 * SPDX-License-Identifier: GPL-3.0-or-later
 * See LICENSE and NOTICE in the repository root. */
//! extDB-RS: pure-Rust drop-in rebuild of extDB3 (Arma extension).
//!
//! The only exported symbol is `RVExtension(char *output, int outputSize,
//! const char *function)` (`__stdcall` on Windows is a no-op distinction
//! on x86_64). Initialization is lazy (first call) — no work happens
//! under the Windows loader lock beyond storing the module handle in
//! `DllMain`. Panics are caught at this boundary and turned into the
//! extDB3Exception error string; output writes are clamped to
//! `outputSize - 1` payload bytes.

use std::ffi::{c_char, c_int, CStr};
use std::path::PathBuf;
#[cfg(windows)]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, RwLock, RwLockReadGuard, RwLockWriteGuard};

pub(crate) mod affinity;
pub mod beguid;
pub mod config;
pub mod db;
pub mod ext;
pub mod format;
pub mod logger;
pub mod pool;
pub mod protocols;
pub mod slowlog;
pub mod sqfparser;
pub mod timeutil;

pub use ext::Ext;

/// Throughputmaxxing allocator: the default Win32 CRT heap serializes
/// fine-grained alloc/free across our 16–64 worker threads (plus the
/// Arma calling thread) — job payloads are allocated on the submit
/// thread and freed on workers, results the reverse. `mimalloc` gives
/// per-thread arenas at the cost of extra RSS (cheap here) and removes
/// that global heap lock from every query / poll. Mirrors why the
/// original C++ extension shipped `tbbmalloc_x64.dll` next to the DLL.
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

static EXT: OnceLock<Ext> = OnceLock::new();

/// Lock a mutex, recovering from poisoning. Every lock in this crate guards
/// plain data (maps, counters, pool/logger state) with no cross-lock
/// invariants that a panic mid-operation could corrupt in a way that makes
/// recovery unsafe: std collections stay structurally valid, and the
/// panicking call itself is converted to an error string at the FFI/worker
/// boundary. Without recovery, one panic would brick the extension for the
/// rest of the process lifetime (every later call re-panics on the poison).
#[inline]
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// RwLock read guard with poison recovery (see [`lock`]).
#[inline]
pub(crate) fn read<T>(lock: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    match lock.read() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// RwLock write guard with poison recovery (see [`lock`]).
#[inline]
pub(crate) fn write<T>(lock: &RwLock<T>) -> RwLockWriteGuard<'_, T> {
    match lock.write() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

#[cfg(windows)]
static MODULE_HANDLE: AtomicUsize = AtomicUsize::new(0);

#[cfg(windows)]
mod ffi_windows {
    use super::MODULE_HANDLE;
    use std::sync::atomic::Ordering;

    /// Store the module handle and shutdown flag ONLY (no work under the
    /// loader lock). Detach only signals; worker threads are never joined
    /// here (that would deadlock under the loader lock).
    #[no_mangle]
    pub extern "system" fn DllMain(
        hinst: *mut std::ffi::c_void,
        reason: u32,
        _reserved: *mut std::ffi::c_void,
    ) -> i32 {
        const DLL_PROCESS_ATTACH: u32 = 1;
        const DLL_PROCESS_DETACH: u32 = 0;
        match reason {
            DLL_PROCESS_ATTACH => {
                MODULE_HANDLE.store(hinst as usize, Ordering::SeqCst);
            }
            DLL_PROCESS_DETACH => {
                // Nothing to do: worker threads belong to the process,
                // which is exiting; joining here would deadlock under the
                // loader lock (see above). No global flag is consulted.
            }
            _ => {}
        }
        1 // TRUE
    }
}

fn module_path() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(p) = windows_module_path() {
            return p;
        }
    }
    #[cfg(unix)]
    {
        if let Some(p) = unix_module_path() {
            return p;
        }
    }
    std::env::current_exe().unwrap_or_else(|_| PathBuf::from("."))
}

#[cfg(windows)]
fn windows_module_path() -> Option<PathBuf> {
    use std::ffi::c_void;
    use windows_sys::Win32::Foundation::HMODULE;
    use windows_sys::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleExW};

    // GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS = 0x4
    let mut hmod: HMODULE = std::ptr::null_mut();
    let addr = RVExtension as *const c_void as *const u16;
    let ok = unsafe { GetModuleHandleExW(0x0000_0004, addr, &mut hmod) };
    if ok == 0 || hmod.is_null() {
        if MODULE_HANDLE.load(Ordering::SeqCst) != 0 {
            hmod = MODULE_HANDLE.load(Ordering::SeqCst) as HMODULE;
        } else {
            return None;
        }
    }
    let mut buf = vec![0u16; 1024];
    let len = loop {
        let len = unsafe { GetModuleFileNameW(hmod, buf.as_mut_ptr(), buf.len() as u32) };
        if len == 0 {
            return None;
        }
        // GetModuleFileNameW returns the buffer size when the path did not
        // fit; grow and retry instead of silently truncating the config dir.
        if (len as usize) < buf.len() || buf.len() >= 32_768 {
            break len as usize;
        }
        buf.resize(buf.len() * 2, 0);
    };
    let s = String::from_utf16_lossy(&buf[..len]);
    Some(PathBuf::from(s))
}

#[cfg(unix)]
fn unix_module_path() -> Option<PathBuf> {
    unsafe {
        let mut info: libc::Dl_info = std::mem::zeroed();
        let ret = libc::dladdr(RVExtension as *const libc::c_void, &mut info);
        if ret == 0 || info.dli_fname.is_null() {
            return None;
        }
        let cstr = CStr::from_ptr(info.dli_fname);
        Some(PathBuf::from(cstr.to_string_lossy().into_owned()))
    }
}

fn global_ext() -> &'static Ext {
    EXT.get_or_init(|| Ext::new(&module_path()))
}

fn write_output(output: *mut c_char, output_size: c_int, bytes: &[u8]) {
    if output.is_null() || output_size <= 0 {
        return;
    }
    let limit = (output_size - 1) as usize;
    // C-string semantics: stop at the first NUL.
    let payload_len = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    let n = payload_len.min(limit);
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), output as *mut u8, n);
        *output.add(n) = 0;
    }
}

/// The Arma extension entry point. `outputSize` includes the NUL
/// terminator, exactly as Arma passes it; the effective payload limit
/// is `outputSize - 1` (the original decremented once in `main.cpp`).
#[no_mangle]
// FFI contract with Arma: pointers are valid for the call duration.
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub extern "C" fn RVExtension(output: *mut c_char, output_size: c_int, function: *const c_char) {
    if output.is_null() || output_size <= 0 {
        return;
    }
    if function.is_null() {
        write_output(output, output_size, b"");
        return;
    }
    // SAFETY: Arma guarantees a NUL-terminated input string, valid for the
    // call duration. Borrowed zero-copy: `Ext::call` copies only for queued
    // async jobs, which own their data.
    let input = unsafe { CStr::from_ptr(function) }.to_bytes();
    let limit = (output_size - 1) as usize;
    // Zero-alloc FFI path: dispatch writes directly into Arma's output
    // buffer. `[3]` / `[5]` / `[2,"<id>"]` replies allocate nothing at
    // all; payloads copy exactly once (DB buffer -> Arma buffer).
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut sink = unsafe { ext::Output::ffi(output as *mut u8, limit) };
        global_ext().call_into(input, limit, &mut sink);
        sink.finish();
    }));
    if caught.is_err() {
        write_output(
            output,
            output_size,
            b"[0,\"Error extDB3Exception Exception\"]",
        );
    }
}
