//! Read-ahead for one open file: while reads follow each other, the next chunk is fetched into
//! the core's cache, so the read that reaches it does not wait for a round trip of its own.

use crate::facade::MAX_READ;
use std::sync::{Mutex, PoisonError};
use telefs_core::error::CoreError;
use telefs_core::storage::RemoteStorage;
use telefs_core::volume::{Handle, Volume};
use tokio_util::sync::CancellationToken;

const CHUNK: u64 = MAX_READ as u64;

#[derive(Default)]
pub(crate) struct ReadAhead(Mutex<State>);

#[derive(Default)]
struct State {
    /// Where the last read ended.
    end: Option<u64>,
    fetch: Option<Fetch>,
}

struct Fetch {
    start: u64,
    stop: CancellationToken,
    done: CancellationToken,
}

impl ReadAhead {
    /// [`Volume::read_cancellable`], reading ahead when `offset` is where the last read ended.
    pub(crate) async fn read<S: RemoteStorage>(
        &self,
        volume: &Volume<S>,
        handle: Handle,
        offset: u64,
        len: usize,
        token: &CancellationToken,
    ) -> Result<Vec<u8>, CoreError> {
        let (sequential, coming) = {
            let mut state = self.state();
            let sequential = state.end == Some(offset);
            if !sequential {
                Self::drop_fetch(&mut state);
            }
            let coming = state
                .fetch
                .as_ref()
                .filter(|f| f.start < offset.saturating_add(len as u64))
                .filter(|f| offset < f.start + CHUNK)
                .map(|f| f.done.clone());
            (sequential, coming)
        };
        // Downloading it a second time would take longer than waiting for it.
        if let Some(done) = coming {
            tokio::select! {
                biased;
                () = token.cancelled() => return Err(CoreError::Cancelled),
                () = done.cancelled() => {}
            }
        }
        let data = volume.read_cancellable(handle, offset, len, token).await?;
        let end = offset.saturating_add(data.len() as u64);
        let mut state = self.state();
        state.end = Some(end);
        // A short read reached the end of the file: there is nothing ahead.
        if sequential
            && data.len() == len
            && volume.read_fills_cache(handle).unwrap_or(false)
            // No chunk starts past the largest offset.
            && let Some(start) = end.checked_next_multiple_of(CHUNK)
        {
            if state.fetch.as_ref().is_none_or(|f| f.start != start) {
                Self::drop_fetch(&mut state);
                state.fetch = Some(Self::fetch(volume.clone(), handle, start));
            }
        }
        Ok(data)
    }

    pub(crate) fn stop(&self) {
        Self::drop_fetch(&mut self.state());
    }

    fn fetch<S: RemoteStorage>(volume: Volume<S>, handle: Handle, start: u64) -> Fetch {
        let stop = CancellationToken::new();
        let done = CancellationToken::new();
        let (token, finished) = (stop.clone(), done.clone().drop_guard());
        tokio::spawn(async move {
            let _finished = finished;
            // Only fills the cache: a failure is reported by the read that needs the bytes.
            let _ = volume
                .read_cancellable(handle, start, CHUNK as usize, &token)
                .await;
        });
        Fetch { start, stop, done }
    }

    fn drop_fetch(state: &mut State) {
        if let Some(fetch) = state.fetch.take() {
            fetch.stop.cancel();
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
