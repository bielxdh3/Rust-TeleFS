//! The time budget of an upload attempt is time without progress: a slow line, the person's
//! speed limit and a wait behind other uploads cost nothing, and an upload that stops moving is
//! still cut.

use super::Volume;
use crate::queue::ATTEMPT_BUDGET;
use crate::storage::RemoteStorage;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, ReadBuf};
use tokio::time::Instant;

/// How often a running attempt is looked at.
const LOOK_EVERY: Duration = Duration::from_secs(60);

tokio::task_local! {
    static ATTEMPT: Arc<Attempt>;
}

/// What one upload attempt is doing.
#[derive(Default)]
pub(super) struct Attempt {
    /// Bytes it moved to or from the remote.
    moved: AtomicU64,
    /// Its sends and checks that the remote is working on now.
    on_wire: AtomicU64,
}

/// The attempt this task works for, to carry into a task it starts.
pub(super) fn attempt() -> Option<Arc<Attempt>> {
    ATTEMPT.try_with(Arc::clone).ok()
}

/// Run `work` as part of `attempt`.
pub(super) fn within<T>(
    attempt: Option<Arc<Attempt>>,
    work: impl Future<Output = T>,
) -> impl Future<Output = T> {
    // boxed for the same reason as in `unless_stalled`
    let work = Box::pin(work);
    async move {
        match attempt {
            Some(attempt) => ATTEMPT.scope(attempt, work).await,
            None => work.await,
        }
    }
}

/// Something on the wire: what it moves counts for the volume and for its own attempt.
pub(super) struct OnWire<'a> {
    volume: &'a AtomicU64,
    attempt: Option<Arc<Attempt>>,
}

impl OnWire<'_> {
    pub(super) fn moved(&self, bytes: u64) {
        self.volume.fetch_add(bytes, Ordering::Relaxed);
        if let Some(attempt) = &self.attempt {
            attempt.moved.fetch_add(bytes, Ordering::Relaxed);
        }
    }
}

impl Drop for OnWire<'_> {
    fn drop(&mut self) {
        if let Some(attempt) = &self.attempt {
            attempt.on_wire.fetch_sub(1, Ordering::Relaxed);
        }
    }
}

/// Counts what the remote takes from a part's stream. A backend reads as it sends, so this is
/// how far the send has got, give or take the chunks it holds.
pub(super) struct Metered<'a, R> {
    pub(super) data: R,
    pub(super) wire: &'a OnWire<'a>,
}

impl<R: AsyncRead + Unpin> AsyncRead for Metered<'_, R> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let polled = Pin::new(&mut self.data).poll_read(cx, buf);
        self.wire.moved((buf.filled().len() - before) as u64);
        polled
    }
}

impl<S: RemoteStorage> Volume<S> {
    pub(super) fn on_wire(&self) -> OnWire<'_> {
        let attempt = attempt();
        if let Some(attempt) = &attempt {
            attempt.on_wire.fetch_add(1, Ordering::Relaxed);
        }
        OnWire {
            volume: &self.inner.moved,
            attempt,
        }
    }

    /// Run `work`, an upload, for as long as it moves: `None` once a whole [`ATTEMPT_BUDGET`]
    /// passed without progress. With nothing on the wire the attempt is waiting for its turn, and
    /// what others move counts for it, as that is what brings the turn closer.
    pub(super) fn unless_stalled<T>(
        &self,
        work: impl Future<Output = T>,
    ) -> impl Future<Output = Option<T>> {
        // boxed before the state machine: held by value it is in there twice, and an upload is
        // large enough for that to overflow a 2 MiB thread stack
        let work = Box::pin(work);
        async move {
            let attempt = Arc::<Attempt>::default();
            let work = ATTEMPT.scope(attempt.clone(), work);
            tokio::pin!(work);
            let mark = || {
                let others = match attempt.on_wire.load(Ordering::Relaxed) {
                    u64::MAX => 0,
                    _ => self.inner.moved.load(Ordering::Relaxed),
                };
                (attempt.moved.load(Ordering::Relaxed), others)
            };
            let (mut seen, mut since) = (mark(), Instant::now());
            loop {
                if let Ok(done) = tokio::time::timeout(LOOK_EVERY, &mut work).await {
                    return Some(done);
                }
                let now = mark();
                if now != seen {
                    (seen, since) = (now, Instant::now());
                } else if since.elapsed() >= ATTEMPT_BUDGET {
                    return None;
                }
            }
        }
    }
}
