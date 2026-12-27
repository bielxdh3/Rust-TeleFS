//! Size of the RAM write buffer ("save my SSD" mode). Each drive has its own: 1 GiB by default,
//! scaled down so that the defaults together stay within 20% of the PC's physical memory. The
//! user may choose more, up to the physical memory.

use crate::protocol::{DEFAULT_WRITE_BUFFER_MB, MAX_WRITE_BUFFER_MB, MIN_WRITE_BUFFER_MB};
use std::sync::OnceLock;

/// The default of earlier versions. A value of exactly this size that was never confirmed by the
/// migration marker counts as "left at the default" and moves up to the new default.
pub const OLD_DEFAULT_MB: u16 = 256;

/// Empty file next to `ui-settings.json` that says the old default has been replaced.
pub const MIGRATION_MARKER: &str = "write-buffer-v2";

/// The most one drive's buffer may be set to: the PC's physical memory. With an unknown amount
/// of memory only the default is allowed.
// shortcut: sizes are u16 MiB, so a PC with more than 64 GiB is held to that; widen if asked.
pub fn ram_cap_mb(total_ram_bytes: Option<u64>) -> u16 {
    let Some(total) = total_ram_bytes else {
        return DEFAULT_WRITE_BUFFER_MB;
    };
    u16::try_from(total >> 20)
        .unwrap_or(u16::MAX)
        .max(MIN_WRITE_BUFFER_MB)
}

/// 20% of the memory of a PC whose cap is `cap_mb`: what the defaults never pass together, and
/// above which the user is warned. A cap of exactly the default means the memory is unknown.
pub fn warning_mb(cap_mb: u16) -> u16 {
    if cap_mb == DEFAULT_WRITE_BUFFER_MB {
        cap_mb
    } else {
        (cap_mb / 5).max(MIN_WRITE_BUFFER_MB)
    }
}

/// The buffer of each of `drives` drives left on automatic: 1 GiB, or an equal part of the 20%.
pub fn default_mb(cap_mb: u16, drives: usize) -> u16 {
    let drives = u16::try_from(drives.max(1)).unwrap_or(u16::MAX);
    DEFAULT_WRITE_BUFFER_MB
        .min(warning_mb(cap_mb) / drives)
        .max(MIN_WRITE_BUFFER_MB)
}

/// The buffer of one drive: its `own` value if the user set one, else the value for all drives.
/// That one left at a default (1 GiB, or what a single drive would get here) is automatic.
pub fn drive_buffer_mb(own: Option<u16>, all: u16, cap_mb: u16, drives: usize) -> u16 {
    let cap = cap_mb.max(MIN_WRITE_BUFFER_MB);
    match own {
        Some(mb) => mb.clamp(MIN_WRITE_BUFFER_MB, cap),
        None if all == DEFAULT_WRITE_BUFFER_MB || all == default_mb(cap_mb, 1) => {
            default_mb(cap_mb, drives)
        }
        None => all.clamp(MIN_WRITE_BUFFER_MB, cap),
    }
}

/// The buffer to use for a stored value: the old default moves to the new one (once, until
/// `migrated`), and the result is kept within the minimum and the PC's memory.
pub fn effective_mb(stored_mb: u16, migrated: bool, cap_mb: u16) -> u16 {
    let wanted = if !migrated && stored_mb == OLD_DEFAULT_MB {
        default_mb(cap_mb, 1)
    } else {
        stored_mb
    };
    wanted.clamp(MIN_WRITE_BUFFER_MB, cap_mb.max(MIN_WRITE_BUFFER_MB))
}

/// Physical memory of this PC, in bytes.
#[cfg(windows)]
pub fn physical_ram_bytes() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut status = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        dwMemoryLoad: 0,
        ullTotalPhys: 0,
        ullAvailPhys: 0,
        ullTotalPageFile: 0,
        ullAvailPageFile: 0,
        ullTotalVirtual: 0,
        ullAvailVirtual: 0,
        ullAvailExtendedVirtual: 0,
    };
    // SAFETY: `status` is a valid MEMORYSTATUSEX with `dwLength` set.
    let ok = unsafe { GlobalMemoryStatusEx(&mut status) };
    (ok != 0 && status.ullTotalPhys > 0).then_some(status.ullTotalPhys)
}

#[cfg(not(windows))]
pub fn physical_ram_bytes() -> Option<u64> {
    None
}

/// The cap for this PC, asked once.
pub fn machine_cap_mb() -> u16 {
    static CAP: OnceLock<u16> = OnceLock::new();
    *CAP.get_or_init(|| ram_cap_mb(physical_ram_bytes()))
}
