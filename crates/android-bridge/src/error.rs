//! Errors as the app sees them: a stable code, never a Rust message or a path.

use telefs_core::error::CoreError;
use telefs_telegram::auth::AuthError;
use telefs_telegram::error::TgError;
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
}

impl ErrorCode {
    pub fn as_str(self) -> &'static str {
        ""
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
    fn from(_: CoreError) -> Self {
        todo!()
    }
}

impl From<AuthError> for BridgeError {
    fn from(_: AuthError) -> Self {
        todo!()
    }
}

impl From<TgError> for BridgeError {
    fn from(_: TgError) -> Self {
        todo!()
    }
}

impl From<SecretError> for BridgeError {
    fn from(_: SecretError) -> Self {
        todo!()
    }
}
