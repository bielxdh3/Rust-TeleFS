//! A seam for test hosts: see each callback before the drive serves it, answer it in the drive's
//! place, or answer a write later. The product never sets one.

use crate::pending::Pending;
use std::sync::Arc;

/// One callback, as a test host sees it.
pub struct Call<'a> {
    pub op: &'static str,
    /// The open's context; 0 while there is none.
    pub ctx: usize,
    pub detail: &'a str,
    /// Offset plus length of a write, else 0.
    pub end: u64,
}

pub enum Reply {
    /// The drive serves the call.
    Serve,
    /// The call is answered with this status and not served.
    Fail(i32),
    /// Writes only: served now, answered when the [`Pending`] is sent. The dispatcher thread is
    /// free meanwhile.
    Defer(Box<dyn FnOnce(Pending) + Send>),
}

#[derive(Clone)]
pub struct Probe(pub Arc<dyn Fn(&Call<'_>) -> Reply + Send + Sync>);

impl std::fmt::Debug for Probe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Probe")
    }
}
