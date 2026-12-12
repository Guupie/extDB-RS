/* extDB-RS
 * Copyright (C) 2026 Luke Grandke
 * SPDX-License-Identifier: GPL-3.0-or-later
 * See LICENSE and NOTICE in the repository root. */
//! CPU affinity (thread pinning) for the threads this crate spawns.
//!
//! Unpinned threads migrate between logical CPUs whenever the host
//! scheduler feels like it; each migration can cost cache warmth and
//! adds jitter. Workers (mostly blocked on the job queue or a MySQL
//! socket) can therefore pin round-robin over the logical CPUs the host
//! process may run on: with the default 1 worker per logical CPU, each
//! CPU carries exactly one worker (explicit worker counts above the
//! logical-CPU count share CPUs round-robin). This is opt-in
//! (`Main.Thread Affinity`, default off): measured on the bench host it
//! cost ~25% async throughput, because a woken worker must wait for
//! its pinned CPU instead of running wherever the scheduler finds a
//! free one.
//!
//! Only threads spawned by this crate are pinned. The synchronous
//! path runs on the calling (Arma) thread, which belongs to the host
//! process and is deliberately never rebound here.
//!
//! Pinning is best-effort: enumeration or `pin_current` failing leaves
//! the thread on the scheduler's default placement (callers log it).
//!
//! CPU identifiers are opaque `usize`s whose meaning is platform
//! defined: Linux uses real CPU ids from `sched_getaffinity`; Windows
//! encodes `group * 64 + bit` (a processor-group affinity mask holds
//! 64 bits), decoded in `pin_current`. Other platforms have no strict
//! affinity API here: `available_cpus` is empty and nothing is pinned.

/// Logical CPUs available to this process, in round-robin order.
/// Empty = pinning unsupported/unavailable on this platform.
pub(crate) fn available_cpus() -> Vec<usize> {
    #[cfg(windows)]
    {
        available_cpus_windows()
    }
    #[cfg(target_os = "linux")]
    {
        available_cpus_linux()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        Vec::new()
    }
}

/// CPU for thread `index`: round-robin over `cpus` (`None` = unpinned).
pub(crate) fn cpu_for_index(index: usize, cpus: &[usize]) -> Option<usize> {
    if cpus.is_empty() {
        None
    } else {
        Some(cpus[index % cpus.len()])
    }
}

/// Pin the calling thread to `cpu` (an id from [`available_cpus`]).
/// Best-effort: `false` means the OS refused (or pinning unsupported).
pub(crate) fn pin_current(cpu: usize) -> bool {
    #[cfg(windows)]
    {
        pin_current_windows(cpu)
    }
    #[cfg(target_os = "linux")]
    {
        pin_current_linux(cpu)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = cpu;
        false
    }
}

fn fallback_cpus() -> Vec<usize> {
    let n = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    (0..n).collect()
}

// ----------------------------------------------------------------------
// Windows: processor-group aware (systems with >64 logical processors).
// ----------------------------------------------------------------------

#[cfg(windows)]
fn available_cpus_windows() -> Vec<usize> {
    use windows_sys::Win32::System::Threading::{
        GetActiveProcessorCount, GetActiveProcessorGroupCount,
    };
    let groups = unsafe { GetActiveProcessorGroupCount() };
    let mut cpus = Vec::new();
    for group in 0..groups {
        let count = unsafe { GetActiveProcessorCount(group) };
        for bit in 0..count.min(64) {
            cpus.push(group as usize * 64 + bit as usize);
        }
    }
    if cpus.is_empty() {
        fallback_cpus()
    } else {
        cpus
    }
}

/// Split an encoded Windows CPU id into `(processor group, bit in group)`.
#[cfg(windows)]
fn split_windows_cpu(cpu: usize) -> (u16, u32) {
    ((cpu / 64) as u16, (cpu % 64) as u32)
}

#[cfg(windows)]
fn pin_current_windows(cpu: usize) -> bool {
    use windows_sys::Win32::System::SystemInformation::GROUP_AFFINITY;
    use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadGroupAffinity};
    let (group, bit) = split_windows_cpu(cpu);
    let affinity = GROUP_AFFINITY {
        Mask: 1usize << bit,
        Group: group,
        Reserved: [0; 3],
    };
    unsafe { SetThreadGroupAffinity(GetCurrentThread(), &affinity, std::ptr::null_mut()) != 0 }
}

// ----------------------------------------------------------------------
// Linux: sched_getaffinity / sched_setaffinity (pid 0 = calling thread).
// ----------------------------------------------------------------------

#[cfg(target_os = "linux")]
fn available_cpus_linux() -> Vec<usize> {
    let mut set: libc::cpu_set_t = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::sched_getaffinity(0, std::mem::size_of_val(&set), &mut set) };
    if rc != 0 {
        return fallback_cpus();
    }
    let bits = std::mem::size_of_val(&set) * 8;
    let cpus: Vec<usize> = (0..bits)
        .filter(|&cpu| unsafe { libc::CPU_ISSET(cpu, &set) })
        .collect();
    if cpus.is_empty() {
        fallback_cpus()
    } else {
        cpus
    }
}

#[cfg(target_os = "linux")]
fn pin_current_linux(cpu: usize) -> bool {
    let mut set: libc::cpu_set_t = unsafe { std::mem::zeroed() };
    // CPU_SET outside the set is UB in C; refuse instead.
    if cpu >= std::mem::size_of_val(&set) * 8 {
        return false;
    }
    unsafe {
        libc::CPU_ZERO(&mut set);
        libc::CPU_SET(cpu, &mut set);
    }
    unsafe { libc::sched_setaffinity(0, std::mem::size_of_val(&set), &set) == 0 }
}

// ----------------------------------------------------------------------
// Test-only readback of the calling thread's pin.
// ----------------------------------------------------------------------

#[cfg(test)]
pub(crate) fn current_pin() -> Option<usize> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::SystemInformation::GROUP_AFFINITY;
        use windows_sys::Win32::System::Threading::{GetCurrentThread, GetThreadGroupAffinity};
        let mut affinity = GROUP_AFFINITY {
            Mask: 0,
            Group: 0,
            Reserved: [0; 3],
        };
        let ok = unsafe { GetThreadGroupAffinity(GetCurrentThread(), &mut affinity) };
        if ok == 0 || affinity.Mask == 0 || !affinity.Mask.is_power_of_two() {
            return None;
        }
        let bit = affinity.Mask.trailing_zeros();
        Some(affinity.Group as usize * 64 + bit as usize)
    }
    #[cfg(target_os = "linux")]
    {
        let mut set: libc::cpu_set_t = unsafe { std::mem::zeroed() };
        let rc = unsafe { libc::sched_getaffinity(0, std::mem::size_of_val(&set), &mut set) };
        if rc != 0 {
            return None;
        }
        let bits = std::mem::size_of_val(&set) * 8;
        let mut found = (0..bits).filter(|&cpu| unsafe { libc::CPU_ISSET(cpu, &set) });
        let first = found.next()?;
        if found.next().is_some() {
            None // multi-CPU mask: not pinned to exactly one CPU
        } else {
            Some(first)
        }
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_robin_wraps() {
        assert_eq!(cpu_for_index(0, &[]), None);
        assert_eq!(cpu_for_index(0, &[4, 6, 8]), Some(4));
        assert_eq!(cpu_for_index(1, &[4, 6, 8]), Some(6));
        assert_eq!(cpu_for_index(2, &[4, 6, 8]), Some(8));
        assert_eq!(cpu_for_index(3, &[4, 6, 8]), Some(4), "wraps");
        assert_eq!(cpu_for_index(7, &[4, 6, 8]), Some(6), "wraps repeatedly");
        assert_eq!(cpu_for_index(9, &[0]), Some(0), "single CPU");
    }

    #[cfg(windows)]
    #[test]
    fn windows_cpu_encoding() {
        assert_eq!(split_windows_cpu(0), (0, 0));
        assert_eq!(split_windows_cpu(63), (0, 63));
        assert_eq!(split_windows_cpu(64), (1, 0));
        assert_eq!(split_windows_cpu(65), (1, 1));
        assert_eq!(split_windows_cpu(128), (2, 0));
    }

    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn pin_applies_on_spawned_thread() {
        let cpus = available_cpus();
        assert!(!cpus.is_empty(), "must enumerate at least one CPU");
        // Pin a throwaway thread (never the test harness thread) and
        // read the pin back inside it.
        for &cpu in [&cpus[0], &cpus[cpus.len() - 1]] {
            let handle = std::thread::spawn(move || {
                assert!(pin_current(cpu), "pin to CPU {cpu} refused");
                assert_eq!(current_pin(), Some(cpu));
            });
            handle.join().unwrap();
        }
    }
}
