//! Read-ahead for one open file: while reads follow each other, the next chunks are fetched into
//! the core's cache, so the reads that reach them do not wait for round trips of their own.

use crate::facade::MAX_READ;
use std::collections::VecDeque;
use std::sync::{Mutex, PoisonError};
use telefs_core::error::CoreError;
use telefs_core::storage::RemoteStorage;
use telefs_core::volume::{Handle, Volume};
use tokio_util::sync::CancellationToken;

const CHUNK: u64 = MAX_READ as u64;
/// The most chunks on their way at once: one less than the downloads the core keeps in memory.
/// shortcut: with the read cache set to 0, several files read at once share that memory and a chunk
/// may be downloaded again; keep fewer ahead then if that setting is used.
const MAX_AHEAD: u64 = 3;

#[derive(Default)]
pub(crate) struct ReadAhead(Mutex<State>);

#[derive(Default)]
struct State {
    /// Where the last read ended.
    end: Option<u64>,
    /// Chunks asked for ahead and not read to their end yet, in file order.
    fetches: VecDeque<Fetch>,
    /// How many to keep ahead: one more for each that is read, so a short look asks for little.
    depth: u64,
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
                Self::drop_fetches(&mut state);
            }
            let coming: Vec<_> = state
                .fetches
                .iter()
                .filter(|f| f.start < offset.saturating_add(len as u64))
                .filter(|f| offset < f.start + CHUNK)
                .map(|f| f.done.clone())
                .collect();
            (sequential, coming)
        };
        // Downloading it a second time would take longer than waiting for it.
        for done in coming {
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
            && let Some(first) = end.checked_next_multiple_of(CHUNK)
            && let Ok(node) = volume.fstat(handle)
        {
            let waiting = state.fetches.len();
            state.fetches.retain(|f| f.start + CHUNK > end);
            let read = (waiting - state.fetches.len()) as u64;
            state.depth = (state.depth + read).clamp(1, MAX_AHEAD);
            let ahead = (0..state.depth)
                .map_while(|i| first.checked_add(i * CHUNK))
                .take_while(|start| *start < node.size);
            for start in ahead {
                if state.fetches.iter().all(|f| f.start != start) {
                    state
                        .fetches
                        .push_back(Self::fetch(volume.clone(), handle, start));
                }
            }
        }
        Ok(data)
    }

    pub(crate) fn stop(&self) {
        Self::drop_fetches(&mut self.state());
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

    fn drop_fetches(state: &mut State) {
        for fetch in state.fetches.drain(..) {
            fetch.stop.cancel();
        }
        state.depth = 0;
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
