//! Size of the RAM write buffer ("save my SSD" mode): 1 GiB by default, up to 4 GiB, and never
//! more than 20% of the PC's physical memory.

use crate::protocol::{DEFAULT_WRITE_BUFFER_MB, MAX_WRITE_BUFFER_MB, MIN_WRITE_BUFFER_MB};
use std::sync::OnceLock;

/// The default of earlier versions. A value of exactly this size that was never confirmed by the
/// migration marker counts as "left at the default" and moves up to the new default.
pub const OLD_DEFAULT_MB: u16 = 256;

/// Empty file next to `ui-settings.json` that says the old default has been replaced.
pub const MIGRATION_MARKER: &str = "write-buffer-v2";

/// The most the buffer may be on a PC with `total_ram_bytes` of memory: 20% of it, at most 4 GiB.
/// With an unknown amount of memory only the default is allowed.
pub fn ram_cap_mb(total_ram_bytes: Option<u64>) -> u16 {
    let Some(total) = total_ram_bytes else {
        return DEFAULT_WRITE_BUFFER_MB;
    };
    let fifth_mb = total / 5 / (1 << 20);
    fifth_mb
        .clamp(
            u64::from(MIN_WRITE_BUFFER_MB),
            u64::from(MAX_WRITE_BUFFER_MB),
        )
        .try_into()
        .unwrap_or(MAX_WRITE_BUFFER_MB)
}

/// The buffer a new drive gets: 1 GiB, or the cap on a PC that cannot give that much.
pub fn default_mb(cap_mb: u16) -> u16 {
    DEFAULT_WRITE_BUFFER_MB.min(cap_mb)
}

/// The buffer to use for a stored value: the old default moves to the new one (once, until
/// `migrated`), and the result is kept within the minimum and the PC's cap.
pub fn effective_mb(stored_mb: u16, migrated: bool, cap_mb: u16) -> u16 {
    let wanted = if !migrated && stored_mb == OLD_DEFAULT_MB {
        default_mb(cap_mb)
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
