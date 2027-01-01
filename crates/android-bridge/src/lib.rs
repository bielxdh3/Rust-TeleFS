//! What the Android app calls in Rust. [`drives`], [`facade`], [`login`], [`uploads`], [`error`]
//! and [`runtime`] are plain Rust and
//! generic over the remote storage, so they are tested on the host; [`ffi`] is the UniFFI shell
//! the Kotlin bindings are generated from.

mod ahead;
pub mod drives;
pub mod error;
pub mod facade;
pub mod ffi;
pub mod login;
#[cfg(feature = "grammers")]
pub mod proxy;
pub mod runtime;
mod shared_channel;
#[cfg(feature = "smoke")]
pub mod smoke;
pub mod speed;
pub mod transfer;
pub mod uploads;
mod versions;

uniffi::setup_scaffolding!();
