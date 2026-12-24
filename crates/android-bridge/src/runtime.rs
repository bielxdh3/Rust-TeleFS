//! The bridge's runtime and the app's way to cancel one call.

use tokio_util::sync::CancellationToken;

/// Cancels the calls it was given to, and only those. Once cancelled it stays cancelled.
#[derive(Clone, Default)]
pub struct Cancellation(CancellationToken);

impl Cancellation {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.cancel();
    }
}
