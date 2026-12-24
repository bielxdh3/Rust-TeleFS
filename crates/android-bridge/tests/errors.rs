use std::time::Duration;
use telefs_android_bridge::error::{BridgeError, ErrorCode};
use telefs_core::error::{CoreError, StorageError};
use telefs_telegram::auth::AuthError;
use telefs_telegram::error::TgError;
use telefs_telegram::secrets::SecretError;

const PATH: &str = "/private/holiday.jpg";

#[track_caller]
fn check(error: impl Into<BridgeError>, code: &str, retry: Option<u32>) {
    let error = error.into();
    // The whole message is the code, so no path or Rust detail can leak through it.
    assert_eq!(error.to_string(), code);
    assert_eq!(error.code.as_str(), code);
    assert_eq!(error.retry_after_seconds, retry);
}

#[test]
fn every_core_error_has_a_stable_code_without_its_detail() {
    check(CoreError::NotFound, "not_found", None);
    check(CoreError::AlreadyExists, "already_exists", None);
    check(CoreError::InvalidName(PATH.into()), "invalid_name", None);
    check(CoreError::NotEmpty, "not_empty", None);
    check(CoreError::IsADirectory, "is_a_directory", None);
    check(CoreError::NotADirectory, "not_a_directory", None);
    check(CoreError::NoSpace, "no_space", None);
    check(CoreError::ReadOnly, "read_only", None);
    check(CoreError::Integrity(PATH.into()), "integrity", None);
    check(
        CoreError::Storage(StorageError::transient(PATH)),
        "storage_transient",
        None,
    );
    check(
        CoreError::Storage(StorageError::permanent(PATH)),
        "storage_permanent",
        None,
    );
    // A wait asked by the server is kept, rounded up to whole seconds.
    let wait = StorageError::transient_after(PATH, Duration::from_millis(1500));
    check(CoreError::Storage(wait), "storage_transient", Some(2));
    check(CoreError::Cancelled, "cancelled", None);
    check(CoreError::Io(std::io::Error::other(PATH)), "io", None);
    check(
        CoreError::Db(rusqlite::Error::QueryReturnedNoRows),
        "db",
        None,
    );
    check(CoreError::InvalidMove("no"), "invalid_move", None);
    check(CoreError::BadHandle, "bad_handle", None);
    check(CoreError::UnsupportedSchema(99), "unsupported_schema", None);
    check(CoreError::NeedsStaging, "needs_staging", None);
    check(CoreError::BadPassword, "bad_password", None);
    check(CoreError::KeyUnavailable, "key_unavailable", None);
    check(CoreError::TooLarge, "too_large", None);
    check(
        CoreError::SourceChanged(PATH.into()),
        "source_changed",
        None,
    );
}

#[test]
fn every_login_error_has_a_stable_code() {
    check(AuthError::InvalidPhone, "invalid_phone", None);
    check(AuthError::CodeInvalid, "code_invalid", None);
    check(AuthError::CodeExpired, "code_expired", None);
    check(AuthError::PasswordInvalid, "password_invalid", None);
    check(AuthError::InvalidCredentials, "invalid_credentials", None);
    check(AuthError::FloodWait(31), "flood_wait", Some(31));
    check(AuthError::TooManyRequests, "too_many_requests", None);
    check(AuthError::QrTimeout, "qr_timeout", None);
    check(AuthError::WrongState("x"), "wrong_state", None);
    check(AuthError::Cancelled, "cancelled", None);
    check(
        AuthError::SessionCheckTimeout(Duration::from_secs(1)),
        "network_timeout",
        None,
    );
    check(
        AuthError::Transport(TgError::Io(PATH.into())),
        "network_transient",
        None,
    );
    check(
        AuthError::Secrets(SecretError::Decrypt),
        "secret_unreadable",
        None,
    );
}

#[test]
fn telegram_errors_separate_waiting_retrying_and_failing() {
    check(
        TgError::rpc(420, "FLOOD_WAIT_12", None),
        "flood_wait",
        Some(12),
    );
    check(TgError::Io(PATH.into()), "network_transient", None);
    check(
        TgError::rpc(500, "INTERNAL", None),
        "network_transient",
        None,
    );
    check(TgError::rpc(400, "CHANNEL_PRIVATE", None), "telegram", None);
    check(TgError::Other(PATH.into()), "telegram", None);
}

#[test]
fn a_secret_that_cannot_be_read_is_told_apart_from_a_failed_disk() {
    check(SecretError::Decrypt, "secret_unreadable", None);
    check(SecretError::Format(PATH.into()), "secret_unreadable", None);
    check(SecretError::Io(PATH.into()), "secret_io", None);
}
