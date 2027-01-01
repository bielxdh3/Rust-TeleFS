//! WinFsp adapter for a `telefs-core` [`Volume`](telefs_core::volume::Volume).
//!
//! The pure parts (error mapping, name/time/flag translation) build everywhere and are unit
//! tested; the driver glue is Windows-only.

pub mod append;
pub mod host;
pub mod status;
pub mod translate;

pub const WINFSP_INSTALL_NOTICE: &str = "WinFsp is not installed. Install the official MSI from https://winfsp.dev/rel/. TeleFS will not bundle or install WinFsp.";

#[cfg(windows)]
mod adapter;
#[cfg(windows)]
mod mount;
#[cfg(windows)]
#[doc(hidden)]
pub mod pending;
#[cfg(windows)]
#[doc(hidden)]
pub mod probe;
#[cfg(windows)]
mod security;

#[cfg(windows)]
pub use mount::{Mount, MountError, MountOptions, UnmountReport, winfsp_available};
