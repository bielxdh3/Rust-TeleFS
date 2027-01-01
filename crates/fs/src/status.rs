//! The single `ErrorKind` -> NTSTATUS table.

use telefs_core::error::ErrorKind;

pub type NtStatus = i32;

pub const SUCCESS: NtStatus = 0;
pub const INVALID_HANDLE: NtStatus = 0xC000_0008u32 as i32;
pub const ACCESS_DENIED: NtStatus = 0xC000_0022u32 as i32;
pub const OBJECT_NAME_INVALID: NtStatus = 0xC000_0033u32 as i32;
pub const OBJECT_NAME_NOT_FOUND: NtStatus = 0xC000_0034u32 as i32;
pub const OBJECT_NAME_COLLISION: NtStatus = 0xC000_0035u32 as i32;
pub const OBJECT_PATH_NOT_FOUND: NtStatus = 0xC000_003Au32 as i32;
pub const MEDIA_WRITE_PROTECTED: NtStatus = 0xC000_00A2u32 as i32;
pub const DISK_FULL: NtStatus = 0xC000_007Fu32 as i32;
pub const DEVICE_NOT_READY: NtStatus = 0xC000_00A3u32 as i32;
pub const FILE_IS_A_DIRECTORY: NtStatus = 0xC000_00BAu32 as i32;
pub const INTERNAL_ERROR: NtStatus = 0xC000_00E5u32 as i32;
pub const UNEXPECTED_IO_ERROR: NtStatus = 0xC000_00E9u32 as i32;
pub const DIRECTORY_NOT_EMPTY: NtStatus = 0xC000_0101u32 as i32;
pub const FILE_CORRUPT_ERROR: NtStatus = 0xC000_0102u32 as i32;
pub const NOT_A_DIRECTORY: NtStatus = 0xC000_0103u32 as i32;
pub const CANCELLED: NtStatus = 0xC000_0120u32 as i32;
pub const IO_DEVICE_ERROR: NtStatus = 0xC000_0185u32 as i32;
pub const UNSUCCESSFUL: NtStatus = 0xC000_0001u32 as i32;
pub const NOT_SUPPORTED: NtStatus = 0xC000_00BBu32 as i32;
pub const WRONG_PASSWORD: NtStatus = 0xC000_006Au32 as i32;
pub const FILE_TOO_LARGE: NtStatus = 0xC000_0904u32 as i32;
pub const REQUEST_ABORTED: NtStatus = 0xC000_0240u32 as i32;
pub const CONNECTION_DISCONNECTED: NtStatus = 0xC000_020Cu32 as i32;

/// Every `ErrorKind`, so tests can prove the table is total.
pub const ALL_KINDS: [ErrorKind; 22] = [
    ErrorKind::NotFound,
    ErrorKind::AlreadyExists,
    ErrorKind::InvalidName,
    ErrorKind::NotEmpty,
    ErrorKind::IsADirectory,
    ErrorKind::NotADirectory,
    ErrorKind::NoSpace,
    ErrorKind::Integrity,
    ErrorKind::StorageTransient,
    ErrorKind::StoragePermanent,
    ErrorKind::Cancelled,
    ErrorKind::Io,
    ErrorKind::Db,
    ErrorKind::InvalidMove,
    ErrorKind::BadHandle,
    ErrorKind::UnsupportedSchema,
    ErrorKind::NeedsStaging,
    ErrorKind::BadPassword,
    ErrorKind::KeyUnavailable,
    ErrorKind::TooLarge,
    ErrorKind::SourceChanged,
    ErrorKind::ReadOnly,
];

pub fn status_of(kind: ErrorKind) -> NtStatus {
    match kind {
        ErrorKind::NotFound => OBJECT_NAME_NOT_FOUND,
        ErrorKind::AlreadyExists => OBJECT_NAME_COLLISION,
        ErrorKind::InvalidName => OBJECT_NAME_INVALID,
        ErrorKind::NotEmpty => DIRECTORY_NOT_EMPTY,
        ErrorKind::IsADirectory => FILE_IS_A_DIRECTORY,
        ErrorKind::NotADirectory => NOT_A_DIRECTORY,
        ErrorKind::NoSpace => DISK_FULL,
        ErrorKind::ReadOnly => MEDIA_WRITE_PROTECTED,
        ErrorKind::Integrity => FILE_CORRUPT_ERROR,
        // Network/flood problems: the application sees ERROR_NOT_READY and may retry.
        ErrorKind::StorageTransient => DEVICE_NOT_READY,
        ErrorKind::StoragePermanent | ErrorKind::Io => IO_DEVICE_ERROR,
        ErrorKind::Cancelled => CANCELLED,
        ErrorKind::Db => UNEXPECTED_IO_ERROR,
        // Root rename/delete and moving a directory into itself.
        ErrorKind::InvalidMove => ACCESS_DENIED,
        ErrorKind::BadHandle => INVALID_HANDLE,
        ErrorKind::UnsupportedSchema => UNSUCCESSFUL,
        // Direct mode refuses random writes: the application sees "not supported".
        ErrorKind::NeedsStaging => NOT_SUPPORTED,
        ErrorKind::BadPassword => WRONG_PASSWORD,
        // Encrypted volume whose key is not unlocked.
        ErrorKind::KeyUnavailable => ACCESS_DENIED,
        // File or part bigger than the remote allows.
        ErrorKind::TooLarge => FILE_TOO_LARGE,
        // Only a direct import can see it; a mounted drive never reports it.
        ErrorKind::SourceChanged => UNSUCCESSFUL,
    }
}

/// Like [`status_of`] for a write through an open handle. There "not found" means the file was
/// deleted under it (cancelled in the app): the application is told the request was aborted,
/// which ends its copy instead of starting it again.
pub fn status_of_open_file(kind: ErrorKind) -> NtStatus {
    match kind {
        ErrorKind::NotFound => REQUEST_ABORTED,
        other => status_of(other),
    }
}

/// Like [`status_of_open_file`] for a direct copy, whose writer waits on the network.
pub fn status_of_direct(kind: ErrorKind) -> NtStatus {
    match kind {
        ErrorKind::StorageTransient => CONNECTION_DISCONNECTED,
        other => status_of_open_file(other),
    }
}

/// Failures of the drive itself (not ordinary answers like "not found"): each one Windows gets
/// is logged with its reason, or an "I/O device error" in Explorer cannot be traced.
pub fn is_fault(kind: ErrorKind) -> bool {
    matches!(
        status_of(kind),
        DISK_FULL
            | DEVICE_NOT_READY
            | IO_DEVICE_ERROR
            | UNEXPECTED_IO_ERROR
            | FILE_CORRUPT_ERROR
            | UNSUCCESSFUL
    )
}

/// Like [`status_of`] for an operation whose *parent* path may be what is missing.
pub fn status_of_for_create(kind: ErrorKind) -> NtStatus {
    match kind {
        ErrorKind::NotFound => OBJECT_PATH_NOT_FOUND,
        // refused after "Cancel all": the copy ends instead of going on with the next file
        ErrorKind::Cancelled => REQUEST_ABORTED,
        other => status_of(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_is_total_and_never_success() {
        for k in ALL_KINDS {
            let s = status_of(k);
            assert_ne!(s, SUCCESS, "{k:?}");
        }
    }

    /// Explorer words this status as a network error with "Try Again"; "not ready" it words as
    /// a destination that does not exist.
    #[test]
    fn a_direct_copy_that_ran_out_of_time_is_a_network_error() {
        assert_eq!(
            status_of_direct(ErrorKind::StorageTransient),
            0xC000_020Cu32 as i32
        );
        assert_eq!(status_of_direct(ErrorKind::NotFound), REQUEST_ABORTED);
    }

    /// A file deleted under an open copy (cancelled in the app) must end that copy.
    #[test]
    fn a_write_to_a_cancelled_file_aborts_the_request() {
        assert_eq!(
            status_of_open_file(ErrorKind::NotFound),
            0xC000_0240u32 as i32
        );
        assert_eq!(status_of_open_file(ErrorKind::NoSpace), DISK_FULL);
    }

    /// A create refused after "Cancel all" must end the copy, like a cancelled write.
    #[test]
    fn a_refused_create_aborts_the_request() {
        assert_eq!(
            status_of_for_create(ErrorKind::Cancelled),
            0xC000_0240u32 as i32
        );
    }

    #[test]
    fn well_known_mappings() {
        assert_eq!(status_of(ErrorKind::NotFound), 0xC000_0034u32 as i32);
        assert_eq!(status_of(ErrorKind::AlreadyExists), 0xC000_0035u32 as i32);
        assert_eq!(status_of(ErrorKind::InvalidName), 0xC000_0033u32 as i32);
        assert_eq!(status_of(ErrorKind::NotEmpty), 0xC000_0101u32 as i32);
        assert_eq!(status_of(ErrorKind::NoSpace), 0xC000_007Fu32 as i32);
        assert_eq!(status_of(ErrorKind::IsADirectory), 0xC000_00BAu32 as i32);
        assert_eq!(status_of(ErrorKind::NotADirectory), 0xC000_0103u32 as i32);
        assert_eq!(status_of(ErrorKind::BadHandle), 0xC000_0008u32 as i32);
        assert_eq!(status_of(ErrorKind::TooLarge), 0xC000_0904u32 as i32);
        assert_eq!(
            status_of_for_create(ErrorKind::NotFound),
            0xC000_003Au32 as i32
        );
        assert_eq!(
            status_of_for_create(ErrorKind::NoSpace),
            status_of(ErrorKind::NoSpace)
        );
    }

    #[test]
    fn failures_of_the_drive_are_logged_and_ordinary_answers_are_not() {
        for k in [
            ErrorKind::StorageTransient,
            ErrorKind::StoragePermanent,
            ErrorKind::Io,
            ErrorKind::Db,
            ErrorKind::Integrity,
            ErrorKind::NoSpace,
        ] {
            assert!(is_fault(k), "{k:?}");
        }
        assert!(!is_fault(ErrorKind::NotFound));
        assert!(!is_fault(ErrorKind::AlreadyExists));
    }

    #[test]
    fn distinct_user_visible_classes() {
        // Not-found, collision, not-empty and disk-full must stay distinguishable to applications.
        let v: Vec<_> = [
            ErrorKind::NotFound,
            ErrorKind::AlreadyExists,
            ErrorKind::NotEmpty,
            ErrorKind::NoSpace,
            ErrorKind::InvalidName,
        ]
        .into_iter()
        .map(status_of)
        .collect();
        let mut d = v.clone();
        d.sort_unstable();
        d.dedup();
        assert_eq!(d.len(), v.len());
    }
}
