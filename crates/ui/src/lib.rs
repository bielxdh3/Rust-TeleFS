//! TeleFS desktop UI (`telefs.exe`): window, tray and nothing else.
//!
//! The UI owns no drive, no Telegram session and no file system: everything goes to the per-user
//! agent over the local IPC pipe (`telefs-ipc`). The crate is split so that almost all behaviour
//! is plain, unit-tested Rust:
//!
//! - [`model`]: the view-model. A pure state machine fed with user [`model::Action`]s and agent
//!   [`backend::Incoming`] messages; it emits IPC requests and platform [`model::Effect`]s.
//! - [`backend`]: the boundary to the agent ([`backend::Backend`]); [`worker`] is the real
//!   implementation (a background thread with its own runtime and pipe connections).
//! - [`theme`], [`widgets`] and [`fonts`]: original desktop design tokens and native fonts.
//! - [`worker`]: the background IPC implementation, separate from the rendering thread.

pub mod backend;
#[doc(hidden)]
pub mod fake;
pub mod fonts;
pub mod format;
pub mod forms;
pub mod model;
pub mod phone;
pub mod settings;
pub mod theme;
pub mod widgets;
pub mod worker;
