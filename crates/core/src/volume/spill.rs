//! Progressive upload while a file is still being written, and the release of local bytes
//! the remote already confirmed. Backpressure: a writer waits while the queue drains.

use super::dirty::Backoff;
use super::*;

impl<S: RemoteStorage> Volume<S> {
    /// The write queue is full: make room or wait for the uploads to do so. Fails with
    /// `NoSpace` when nothing can free space (or the wait ran out).
    pub(super) async fn make_room(&self, _id: NodeId, wait: &mut Backoff) -> Result<()> {
        if self.inner.cfg.staging_limit.is_none() || !wait.wait().await {
            return Err(CoreError::NoSpace);
        }
        Ok(())
    }
}
