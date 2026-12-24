//! What the Android app calls in Rust. Plain Rust and generic over the remote storage, so it is
//! tested on the host; the generated-bindings layer stays outside [`facade`], [`error`] and
//! [`runtime`].

pub mod error;
pub mod facade;
pub mod runtime;
