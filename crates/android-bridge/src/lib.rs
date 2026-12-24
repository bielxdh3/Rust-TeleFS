//! What the Android app calls in Rust. Plain Rust and generic over the remote storage, so it is
//! tested on the host; the generated-bindings layer stays outside [`facade`] and [`error`].

pub mod error;
pub mod facade;
