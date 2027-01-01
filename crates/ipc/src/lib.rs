//! Local IPC between the TeleFS agent and its clients (UI, CLI).
//!
//! Small and explicit on purpose: JSON messages in length-prefixed frames, a protocol version in
//! every request, a hard limit on every frame and field, and no secret ever printed by `Debug`.
//! The transport is a per-user named pipe (Windows only); everything else is transport-agnostic
//! and tested over in-memory streams.

pub mod conn;
pub mod data_dir;
pub mod frame;
pub mod protocol;
pub mod proxy;
pub mod speed;
pub mod start_error;
pub mod write_buffer;

#[cfg(windows)]
pub mod pipe;
#[cfg(windows)]
mod winsec;
