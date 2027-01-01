//! Telegram backend for `telefs-core`.
//!
//! All logic (auth state machine, channel handling, upload/download planning, retry policy,
//! snapshots) is written against the small [`transport::Transport`] trait, so it is tested
//! without network. The real MTProto implementation lives in `grammers_impl` (feature
//! `grammers`).

pub mod auth;
pub mod channel;
pub mod error;
#[cfg(feature = "grammers")]
pub mod grammers_impl;
pub mod lanes;
pub mod limiter;
pub mod open_key;
pub mod proxy;
pub mod ranges;
pub mod secrets;
pub mod snapshot;
pub mod storage;
pub mod sync_log;
pub mod testing;
pub mod transport;
