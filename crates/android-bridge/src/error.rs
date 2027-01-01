//! Errors as the app sees them: a stable code, never a Rust message or a path.

use std::time::Duration;
use telefs_core::error::{CoreError, ErrorKind};
use telefs_telegram::auth::AuthError;
use telefs_telegram::error::{Action, TgError, classify};
use telefs_telegram::secrets::SecretError;

/// The codes are part of the app's contract: add new ones, never rename or reuse one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorCode {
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
    /// The file has no content yet, or lost it before it was ever uploaded.
    Incomplete,
    InvalidPhone,
    CodeInvalid,
    CodeExpired,
    PasswordInvalid,
    InvalidCredentials,
    FloodWait,
    TooManyRequests,
    QrTimeout,
    WrongState,
    NetworkTimeout,
    NetworkTransient,
    Telegram,
    SecretUnreadable,
    SecretIo,
    /// This phone has files or changes that Telegram does not.
    Unsent,
    /// Another drive here keeps files in this drive's channel.
    InUse,
    /// The drive's password was removed: one cannot be set again.
    PasswordRemoved,
}

impl ErrorCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotFound => "not_found",
            Self::AlreadyExists => "already_exists",
            Self::InvalidName => "invalid_name",
            Self::NotEmpty => "not_empty",
            Self::IsADirectory => "is_a_directory",
            Self::NotADirectory => "not_a_directory",
            Self::NoSpace => "no_space",
            Self::ReadOnly => "read_only",
            Self::Integrity => "integrity",
            Self::StorageTransient => "storage_transient",
            Self::StoragePermanent => "storage_permanent",
            Self::Cancelled => "cancelled",
            Self::Io => "io",
            Self::Db => "db",
            Self::InvalidMove => "invalid_move",
            Self::BadHandle => "bad_handle",
            Self::UnsupportedSchema => "unsupported_schema",
            Self::NeedsStaging => "needs_staging",
            Self::BadPassword => "bad_password",
            Self::KeyUnavailable => "key_unavailable",
            Self::TooLarge => "too_large",
            Self::SourceChanged => "source_changed",
            Self::Incomplete => "incomplete",
            Self::InvalidPhone => "invalid_phone",
            Self::CodeInvalid => "code_invalid",
            Self::CodeExpired => "code_expired",
            Self::PasswordInvalid => "password_invalid",
            Self::InvalidCredentials => "invalid_credentials",
            Self::FloodWait => "flood_wait",
            Self::TooManyRequests => "too_many_requests",
            Self::QrTimeout => "qr_timeout",
            Self::WrongState => "wrong_state",
            Self::NetworkTimeout => "network_timeout",
            Self::NetworkTransient => "network_transient",
            Self::Telegram => "telegram",
            Self::SecretUnreadable => "secret_unreadable",
            Self::SecretIo => "secret_io",
            Self::Unsent => "unsent",
            Self::InUse => "in_use",
            Self::PasswordRemoved => "password_removed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{}", code.as_str())]
pub struct BridgeError {
    pub code: ErrorCode,
    /// Set when the server said how long to wait.
    pub retry_after_seconds: Option<u32>,
}

impl From<ErrorCode> for BridgeError {
    fn from(code: ErrorCode) -> Self {
        Self {
            code,
            retry_after_seconds: None,
        }
    }
}

impl From<CoreError> for BridgeError {
    fn from(error: CoreError) -> Self {
        let code = match error.kind() {
            ErrorKind::NotFound => ErrorCode::NotFound,
            ErrorKind::AlreadyExists => ErrorCode::AlreadyExists,
            ErrorKind::InvalidName => ErrorCode::InvalidName,
            ErrorKind::NotEmpty => ErrorCode::NotEmpty,
            ErrorKind::IsADirectory => ErrorCode::IsADirectory,
            ErrorKind::NotADirectory => ErrorCode::NotADirectory,
            ErrorKind::NoSpace => ErrorCode::NoSpace,
            ErrorKind::ReadOnly => ErrorCode::ReadOnly,
            ErrorKind::Integrity => ErrorCode::Integrity,
            ErrorKind::StorageTransient => ErrorCode::StorageTransient,
            ErrorKind::StoragePermanent => ErrorCode::StoragePermanent,
            ErrorKind::Cancelled => ErrorCode::Cancelled,
            ErrorKind::Io => ErrorCode::Io,
            ErrorKind::Db => ErrorCode::Db,
            ErrorKind::InvalidMove => ErrorCode::InvalidMove,
            ErrorKind::BadHandle => ErrorCode::BadHandle,
            ErrorKind::UnsupportedSchema => ErrorCode::UnsupportedSchema,
            ErrorKind::NeedsStaging => ErrorCode::NeedsStaging,
            ErrorKind::BadPassword => ErrorCode::BadPassword,
            ErrorKind::KeyUnavailable => ErrorCode::KeyUnavailable,
            ErrorKind::TooLarge => ErrorCode::TooLarge,
            ErrorKind::SourceChanged => ErrorCode::SourceChanged,
        };
        let wait = match &error {
            CoreError::Storage(storage) => storage.retry_after,
            _ => None,
        };
        Self {
            code,
            retry_after_seconds: wait.map(whole_seconds),
        }
    }
}

/// Rounded up: retrying early would only be told to wait again.
fn whole_seconds(wait: Duration) -> u32 {
    let seconds = wait.as_secs() + u64::from(wait.subsec_nanos() > 0);
    u32::try_from(seconds).unwrap_or(u32::MAX)
}

impl From<AuthError> for BridgeError {
    fn from(error: AuthError) -> Self {
        let code = match error {
            AuthError::InvalidPhone => ErrorCode::InvalidPhone,
            AuthError::CodeInvalid => ErrorCode::CodeInvalid,
            AuthError::CodeExpired => ErrorCode::CodeExpired,
            AuthError::PasswordInvalid => ErrorCode::PasswordInvalid,
            AuthError::InvalidCredentials => ErrorCode::InvalidCredentials,
            AuthError::FloodWait(seconds) => return flood_wait(seconds),
            AuthError::TooManyRequests => ErrorCode::TooManyRequests,
            AuthError::QrTimeout => ErrorCode::QrTimeout,
            AuthError::WrongState(_) => ErrorCode::WrongState,
            AuthError::Cancelled => ErrorCode::Cancelled,
            AuthError::SessionCheckTimeout(_) => ErrorCode::NetworkTimeout,
            AuthError::Transport(error) => return error.into(),
            AuthError::Secrets(error) => return error.into(),
        };
        code.into()
    }
}

fn flood_wait(seconds: u32) -> BridgeError {
    BridgeError {
        code: ErrorCode::FloodWait,
        retry_after_seconds: Some(seconds),
    }
}

impl From<TgError> for BridgeError {
    fn from(error: TgError) -> Self {
        match classify(&error) {
            Action::Flood(seconds) => flood_wait(seconds),
            Action::RetryNow => ErrorCode::NetworkTransient.into(),
            _ => ErrorCode::Telegram.into(),
        }
    }
}

impl From<SecretError> for BridgeError {
    fn from(error: SecretError) -> Self {
        match error {
            // Ask for a new login; after an i/o failure the secret is kept and tried again.
            SecretError::Decrypt | SecretError::Format(_) => ErrorCode::SecretUnreadable.into(),
            SecretError::Io(_) => ErrorCode::SecretIo.into(),
        }
    }
}
