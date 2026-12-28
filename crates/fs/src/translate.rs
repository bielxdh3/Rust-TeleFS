//! Pure translations between core types and the WinFsp/Windows representation.

use telefs_core::catalog::{Node, NodeKind};

pub const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
pub const FILE_ATTRIBUTE_ARCHIVE: u32 = 0x20;
pub const FILE_ATTRIBUTE_READONLY: u32 = 0x1;
pub const FILE_ATTRIBUTE_OFFLINE: u32 = 0x1000;
pub const INVALID_FILE_ATTRIBUTES: u32 = u32::MAX;
pub const FILE_DIRECTORY_FILE: u32 = 0x1;
pub const FILE_NON_DIRECTORY_FILE: u32 = 0x40;
/// Allocation granularity reported to Windows (matches the sector/cluster geometry we declare).
pub const ALLOCATION_UNIT: u64 = 4096;

/// Milliseconds since the Unix epoch -> FILETIME (100 ns ticks since 1601-01-01).
pub fn ms_to_filetime(ms: i64) -> u64 {
    const EPOCH_DIFF_100NS: i64 = 116_444_736_000_000_000;
    (ms.saturating_mul(10_000).saturating_add(EPOCH_DIFF_100NS)).max(0) as u64
}

/// FILETIME (100 ns ticks since 1601-01-01) -> milliseconds since the Unix epoch.
pub fn filetime_to_ms(filetime: u64) -> i64 {
    const EPOCH_DIFF_100NS: i128 = 116_444_736_000_000_000;
    let ms = (i128::from(filetime) - EPOCH_DIFF_100NS) / 10_000;
    ms.clamp(i64::MIN as i128, i64::MAX as i128) as i64
}

pub fn attributes(kind: NodeKind, readonly: bool) -> u32 {
    let kind = match kind {
        NodeKind::Dir => FILE_ATTRIBUTE_DIRECTORY,
        NodeKind::File => FILE_ATTRIBUTE_ARCHIVE,
    };
    kind | if readonly { FILE_ATTRIBUTE_READONLY } else { 0 }
}

pub fn allocation_size(size: u64) -> u64 {
    size.div_ceil(ALLOCATION_UNIT)
        .saturating_mul(ALLOCATION_UNIT)
}

/// `CreateOptions` says what the caller insists on.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Want {
    Dir,
    File,
    Any,
}

pub fn want(create_options: u32) -> Want {
    if create_options & FILE_DIRECTORY_FILE != 0 {
        Want::Dir
    } else if create_options & FILE_NON_DIRECTORY_FILE != 0 {
        Want::File
    } else {
        Want::Any
    }
}

/// Where a write lands and how many bytes are allowed, after `WriteToEndOfFile` and
/// `ConstrainedIo` (paging I/O must never extend the file). `None` = nothing to write.
pub fn write_window(
    offset: u64,
    len: usize,
    file_size: u64,
    to_end: bool,
    constrained: bool,
) -> Option<(u64, usize)> {
    let offset = if to_end { file_size } else { offset };
    let len = if constrained {
        if offset >= file_size {
            return None;
        }
        len.min((file_size - offset).min(usize::MAX as u64) as usize)
    } else {
        len
    };
    Some((offset, len))
}

/// NTFS semantics of `SetAllocationSize`: only shrinking below the file size changes data.
pub fn allocation_truncates(new_alloc: u64, file_size: u64) -> Option<u64> {
    (new_alloc < file_size).then_some(new_alloc)
}

pub fn is_dir(n: &Node) -> bool {
    n.kind == NodeKind::Dir
}

/// `(total, free)` bytes Windows is told for a drive of `capacity` holding `used` bytes of files.
pub fn volume_space(capacity: u64, used: u64) -> (u64, u64) {
    (capacity, capacity.saturating_sub(used))
}

/// A file that only exists in Telegram: Explorer must not read it for thumbnails.
pub fn remote_view(attributes: u32) -> u32 {
    attributes | FILE_ATTRIBUTE_OFFLINE
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_remote_view_file_is_marked_offline_so_explorer_does_not_read_it() {
        let file = super::attributes(telefs_core::catalog::NodeKind::File, true);
        assert_eq!(super::remote_view(file), file | 0x1000);
    }

    #[test]
    fn free_space_is_the_drive_size_minus_the_stored_files() {
        assert_eq!(
            super::volume_space(100 << 40, 3 << 40),
            (100 << 40, 97 << 40)
        );
        assert_eq!(super::volume_space(1 << 30, 5 << 30), (1 << 30, 0));
    }

    use super::*;

    #[test]
    fn filetime_epoch_and_now() {
        assert_eq!(ms_to_filetime(0), 116_444_736_000_000_000);
        assert_eq!(ms_to_filetime(1_000), 116_444_736_000_000_000 + 10_000_000);
        assert_eq!(ms_to_filetime(i64::MIN), 0);
        assert_eq!(filetime_to_ms(ms_to_filetime(0)), 0);
        assert_eq!(filetime_to_ms(ms_to_filetime(-1)), -1);
    }

    #[test]
    fn allocation_rounds_up() {
        assert_eq!(allocation_size(0), 0);
        assert_eq!(allocation_size(1), 4096);
        assert_eq!(allocation_size(4096), 4096);
        assert_eq!(allocation_size(4097), 8192);
        assert_eq!(allocation_size(u64::MAX), u64::MAX); // saturates, no panic
    }

    #[test]
    fn create_options() {
        assert_eq!(want(FILE_DIRECTORY_FILE), Want::Dir);
        assert_eq!(want(FILE_NON_DIRECTORY_FILE | 0x1000), Want::File);
        assert_eq!(want(0x1000), Want::Any);
    }

    #[test]
    fn write_windows() {
        assert_eq!(write_window(10, 5, 100, false, false), Some((10, 5)));
        assert_eq!(write_window(10, 5, 100, true, false), Some((100, 5)));
        assert_eq!(write_window(98, 5, 100, false, true), Some((98, 2)));
        assert_eq!(write_window(100, 5, 100, false, true), None);
        assert_eq!(write_window(0, 5, 100, true, true), None);
        assert_eq!(write_window(0, 0, 0, false, false), Some((0, 0)));
    }

    #[test]
    fn allocation_size_rules() {
        assert_eq!(allocation_truncates(10, 100), Some(10));
        assert_eq!(allocation_truncates(100, 100), None);
        assert_eq!(allocation_truncates(4096, 100), None);
    }
}
