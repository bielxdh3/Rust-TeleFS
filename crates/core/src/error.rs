//! Error types with stable kinds so an agent can map them to NTSTATUS later.

use std::fmt;
use std::time::Duration;

/// Failure reported by a [`crate::storage::RemoteStorage`] backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageError {
    /// Transient errors may succeed when retried (network drop, flood wait).
    pub transient: bool,
    pub message: String,
    /// Minimum time before retrying when the remote server requests a wait.
    pub retry_after: Option<Duration>,
}

impl StorageError {
    pub fn transient(message: impl Into<String>) -> Self {
        Self {
            transient: true,
            message: message.into(),
            retry_after: None,
        }
    }

    pub fn transient_after(message: impl Into<String>, retry_after: Duration) -> Self {
        Self {
            transient: true,
            message: message.into(),
            retry_after: Some(retry_after),
        }
    }

    pub fn permanent(message: impl Into<String>) -> Self {
        Self {
            transient: false,
            message: message.into(),
            retry_after: None,
        }
    }
}

impl fmt::Display for StorageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let class = if self.transient {
            "transient"
        } else {
            "permanent"
        };
        write!(f, "{class} storage error: {}", self.message)
    }
}

impl std::error::Error for StorageError {}

/// Stable, `Copy` classification of [`CoreError`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorKind {
    NotFound,
    AlreadyExists,
    InvalidName,
    NotEmpty,
    IsADirectory,
    NotADirectory,
    NoSpace,
    ReadOnly,
    Integrity,
    StorageTransient,
    StoragePermanent,
    Cancelled,
    Io,
    Db,
    InvalidMove,
    BadHandle,
    UnsupportedSchema,
    NeedsStaging,
    BadPassword,
    KeyUnavailable,
    TooLarge,
    SourceChanged,
}

#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    #[error("not found")]
    NotFound,
    #[error("already exists")]
    AlreadyExists,
    #[error("invalid name: {0}")]
    InvalidName(String),
    #[error("directory not empty")]
    NotEmpty,
    #[error("is a directory")]
    IsADirectory,
    #[error("not a directory")]
    NotADirectory,
    #[error("cache is full of unconfirmed data")]
    NoSpace,
    #[error("the drive is read-only until the login is confirmed")]
    ReadOnly,
    #[error("integrity check failed: {0}")]
    Integrity(String),
    #[error(transparent)]
    Storage(#[from] StorageError),
    #[error("cancelled")]
    Cancelled,
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
    #[error("database error: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("invalid move: {0}")]
    InvalidMove(&'static str),
    #[error("invalid or closed handle")]
    BadHandle,
    #[error("random writes need staging: direct mode only supports sequential whole-file writes")]
    NeedsStaging,
    #[error("wrong password")]
    BadPassword,
    #[error("the part is encrypted but no key was supplied")]
    KeyUnavailable,
    #[error("the file would exceed the supported maximum size")]
    TooLarge,
    #[error("the source changed during the import: {0}")]
    SourceChanged(String),
    #[error("database schema version {0} is newer than this build supports")]
    UnsupportedSchema(u32),
}

impl CoreError {
    pub fn kind(&self) -> ErrorKind {
        match self {
            Self::NotFound => ErrorKind::NotFound,
            Self::AlreadyExists => ErrorKind::AlreadyExists,
            Self::InvalidName(_) => ErrorKind::InvalidName,
            Self::NotEmpty => ErrorKind::NotEmpty,
            Self::IsADirectory => ErrorKind::IsADirectory,
            Self::NotADirectory => ErrorKind::NotADirectory,
            Self::NoSpace => ErrorKind::NoSpace,
            Self::ReadOnly => ErrorKind::ReadOnly,
            Self::Integrity(_) => ErrorKind::Integrity,
            Self::Storage(e) if e.transient => ErrorKind::StorageTransient,
            Self::Storage(_) => ErrorKind::StoragePermanent,
            Self::Cancelled => ErrorKind::Cancelled,
            Self::Io(_) => ErrorKind::Io,
            Self::Db(_) => ErrorKind::Db,
            Self::InvalidMove(_) => ErrorKind::InvalidMove,
            Self::BadHandle => ErrorKind::BadHandle,
            Self::UnsupportedSchema(_) => ErrorKind::UnsupportedSchema,
            Self::NeedsStaging => ErrorKind::NeedsStaging,
            Self::BadPassword => ErrorKind::BadPassword,
            Self::KeyUnavailable => ErrorKind::KeyUnavailable,
            Self::TooLarge => ErrorKind::TooLarge,
            Self::SourceChanged(_) => ErrorKind::SourceChanged,
        }
    }
}

pub type Result<T> = std::result::Result<T, CoreError>;
