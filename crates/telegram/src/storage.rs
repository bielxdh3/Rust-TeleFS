//! `TelegramStorage`: `telefs_core::storage::RemoteStorage` over a [`Transport`].
//!
//! A part is one document message in the volume channel. Uploads stream 512 KiB file parts
//! (bounded parallelism); downloads map ranges onto the 512 KiB grid. Errors are retried
//! per the classification in [`crate::error`]: FLOOD_WAIT is slept (with a cap), connection
//! errors back off exponentially, stale file references are refreshed once, FILE_MIGRATE
//! switches data center. What cannot be retried here is surfaced as transient or permanent
//! `StorageError` for the core's own retry policy.

use crate::error::{Action, TgError, classify};
use crate::ranges::{self, BIG_FILE, PART_SIZE, plan_fetches};
use crate::transport::{ChannelRef, ChannelRoute, DocRef, DocumentUpload, Message, Transport};
use futures_util::StreamExt;
use futures_util::future::BoxFuture;
use futures_util::stream::FuturesUnordered;
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use telefs_core::error::StorageError;
use telefs_core::storage::{RemoteRef, RemoteStorage, UploadId};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::sync::{RwLock, Semaphore};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

#[cfg(test)]
std::thread_local! {
    static DOWNLOAD_TASKS: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}

#[cfg(test)]
struct DownloadTaskProbe;

#[cfg(test)]
impl DownloadTaskProbe {
    fn begin() -> Self {
        DOWNLOAD_TASKS.with(|tasks| {
            let (active, peak) = tasks.get();
            let active = active + 1;
            tasks.set((active, peak.max(active)));
        });
        Self
    }

    fn reset() {
        DOWNLOAD_TASKS.with(|tasks| tasks.set((0, 0)));
    }

    fn peak() -> usize {
        DOWNLOAD_TASKS.with(|tasks| tasks.get().1)
    }
}

#[cfg(test)]
impl Drop for DownloadTaskProbe {
    fn drop(&mut self) {
        DOWNLOAD_TASKS.with(|tasks| {
            let (active, peak) = tasks.get();
            tasks.set((active.saturating_sub(1), peak));
        });
    }
}

/// Every caption we write starts with this tag; deletion refuses messages without it.
pub const CAPTION_TAG: &str = "telefs:1";

/// The word in a tagged document's caption that identifies its publication.
pub(crate) fn upload_marker(id: &UploadId) -> String {
    format!("tfspub{}", hex(id.as_bytes()))
}

pub fn is_telefs_caption(text: &str) -> bool {
    text.split_whitespace().next() == Some(CAPTION_TAG)
}

/// How many times the marker search is asked after RANDOM_ID_DUPLICATE before giving up.
pub const MARKER_LOOKUPS: u32 = 4;

/// What one search for a part's upload marker found.
enum PartSearch {
    /// The part is published in this channel.
    Found(RemoteRef),
    /// Every channel answered and none holds the marker, yet: a search can lag behind a
    /// publication. Carries the marker, for the message.
    Absent(String),
    /// A channel refused the search, so the part is unaccounted for.
    Unknown(StorageError),
}

#[derive(Debug, Clone)]
pub struct StorageConfig {
    pub upload_parallelism: usize,
    /// Shared agent RAM budget charged for the two live payload copies per chunk request.
    pub upload_ram_budget: Option<Arc<telefs_core::cache::RamBudget>>,
    pub download_parallelism: usize,
    /// Retries for connection errors before the error is handed to the core as transient.
    pub max_retries: u32,
    pub backoff_base: Duration,
    pub backoff_max: Duration,
    /// The longest FLOOD_WAIT slept here before the request is sent again; a longer one is surfaced
    /// as transient. An hour: the longest an upload attempt may run (the queue cuts an attempt after
    /// that), so a wait within it is one the attempt can still sit out.
    pub flood_cap: Duration,
    /// Flood waits tolerated in a row for one call.
    pub max_floods: u32,
    /// How long one chunk upload may go without an answer before it is given up and sent
    /// again. A request the server never answers would otherwise hold its part's memory and
    /// the file's upload lock for as long as it hangs.
    pub chunk_timeout: Duration,
    /// How long one document publication may go without an answer before it is sent again with
    /// the same random_id (Telegram answers a repeat with RANDOM_ID_DUPLICATE if the first one
    /// was accepted). Without it, a lost answer parks every part of the file in "uploading".
    pub publish_timeout: Duration,
    /// How long one metadata call (get, delete, marker search) may go without an answer before
    /// it is sent again. A FLOOD_WAIT comes back as an error (the connection does not sleep it),
    /// so its wait happens outside this timeout.
    pub call_timeout: Duration,
    /// Active time one operation may spend before it gives up with a transient error: its attempts
    /// (each cut at its timeout) and the flood waits that fit in what is left count; backoff sleeps
    /// do not. A flood wait that does not fit is still sat out, and the budget starts over after it.
    /// Without the budget, timeouts and flood waits alternating would multiply until the retry
    /// counts ran out.
    pub operation_deadline: Duration,
}

impl Default for StorageConfig {
    fn default() -> Self {
        Self {
            upload_parallelism: 8,
            upload_ram_budget: None,
            download_parallelism: 4,
            max_retries: 5,
            backoff_base: Duration::from_millis(500),
            backoff_max: Duration::from_secs(30),
            flood_cap: Duration::from_secs(60 * 60),
            max_floods: 8,
            chunk_timeout: Duration::from_secs(30),
            publish_timeout: Duration::from_secs(60),
            call_timeout: Duration::from_secs(30),
            operation_deadline: Duration::from_secs(300),
        }
    }
}

struct Inner<T> {
    t: Arc<T>,
    channel: ChannelRef,
    cfg: StorageConfig,
    premium: AtomicBool,
    /// See [`TelegramStorage::set_held`].
    held: AtomicBool,
    /// See [`TelegramStorage::newer_list`].
    newer_list: AtomicU8,
    /// See [`TelegramStorage::looks_held`].
    looks_from: Mutex<Option<std::time::Instant>>,
    docs: Mutex<HashMap<(MessageSource, i32), DocRef>>,
    routes: Mutex<Routing>,
    cancel: CancellationToken,
    /// Answers of the chunk uploads, to tell a slow uplink from a stuck one.
    chunk_progress: crate::lanes::Progress,
    /// When the latest flood wait answered to a request here ends.
    waiting_until: Mutex<Option<tokio::time::Instant>>,
    pacer: Mutex<PublishPacer>,
    /// Bytes of upload chunks Telegram acknowledged, for the speed shown while parts are sent.
    uploaded_bytes: std::sync::atomic::AtomicU64,
    /// Data centers that already accept the account's copied authorization. Held across the
    /// import, so concurrent reads on one data center copy it once.
    dc_auth: tokio::sync::Mutex<HashSet<i32>>,
}

#[derive(Default)]
struct Routing {
    folders: HashMap<String, ChannelRef>,
    allowed: HashSet<ChannelRef>,
    /// Channels that files posted by other PCs through sync live in. Kept apart from `allowed`,
    /// which every route change replaces.
    synced: HashSet<ChannelRef>,
    synced_file: Option<PathBuf>,
    allowed_dialogs: HashSet<i64>,
}

pub struct TelegramStorage<T> {
    inner: Arc<Inner<T>>,
}

/// Prevents a sync pass from starting channel writes after it has been disabled.
#[derive(Clone)]
pub struct SyncSendGate {
    enabled: Arc<AtomicBool>,
    generation: Arc<AtomicU64>,
    active: Arc<RwLock<()>>,
}

impl SyncSendGate {
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled: Arc::new(AtomicBool::new(enabled)),
            generation: Arc::new(AtomicU64::new(0)),
            active: Arc::new(RwLock::new(())),
        }
    }

    pub fn close(&self) {
        if self.enabled.swap(false, Ordering::SeqCst) {
            self.generation.fetch_add(1, Ordering::SeqCst);
        }
    }

    pub fn open(&self) {
        if !self.enabled.swap(true, Ordering::SeqCst) {
            self.generation.fetch_add(1, Ordering::SeqCst);
        }
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    /// Wait only for writes admitted before `close`; callers must not report success on timeout.
    pub async fn wait_idle(&self, timeout: Duration) -> bool {
        tokio::time::timeout(timeout, self.active.write())
            .await
            .is_ok()
    }

    pub async fn run<R, F, Fut>(&self, send: F) -> Option<R>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = R>,
    {
        // Keep the lease through the future so a successful close cannot overtake a send.
        let _active = self.active.read().await;
        if !self.enabled.load(Ordering::SeqCst) {
            return None;
        }
        Some(send().await)
    }
}

pub(crate) enum SnapshotReadError {
    MissingDocument,
    ShortDocument,
    Storage(StorageError),
}

impl<T> Clone for TelegramStorage<T> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
        }
    }
}

fn permanent(msg: impl Into<String>) -> StorageError {
    StorageError::permanent(msg)
}

fn transient(msg: impl Into<String>) -> StorageError {
    StorageError::transient(msg)
}

fn jitter(max_ms: u64) -> Duration {
    let mut b = [0u8; 2];
    let _ = getrandom::fill(&mut b);
    Duration::from_millis(u64::from(u16::from_le_bytes(b)) % (max_ms + 1))
}

/// `tg1:<channel id>:<access hash>:<message id>`
pub fn encode_ref(channel: ChannelRef, message: i32) -> RemoteRef {
    RemoteRef(format!(
        "tg1:{}:{}:{}",
        channel.id, channel.access_hash, message
    ))
}

pub fn decode_ref(r: &RemoteRef) -> Option<(ChannelRef, i32)> {
    let mut it = r.0.strip_prefix("tg1:")?.split(':');
    let channel = ChannelRef {
        id: it.next()?.parse().ok()?,
        access_hash: it.next()?.parse().ok()?,
    };
    let message = it.next()?.parse().ok()?;
    it.next().is_none().then_some((channel, message))
}

/// `tg-dialog1:<account-local dialog id>:<message id>` identifies a selected existing message.
pub fn encode_dialog_ref(dialog: i64, message: i32) -> RemoteRef {
    RemoteRef(format!("tg-dialog1:{dialog}:{message}"))
}

pub fn decode_dialog_ref(r: &RemoteRef) -> Option<(i64, i32)> {
    let mut it = r.0.strip_prefix("tg-dialog1:")?.split(':');
    let dialog = it.next()?.parse().ok()?;
    let message = it.next()?.parse().ok()?;
    it.next().is_none().then_some((dialog, message))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum MessageSource {
    Channel(ChannelRef),
    Dialog(i64),
}

/// The most documents a quiet spell saves up to send at once while publications are spaced.
const PUBLISH_BURST: u32 = 20;
/// The spacing after the burst, once Telegram has asked to wait; before that nothing is spaced.
/// Telegram does not document a limit. A real account publishing about 3.4 documents a second
/// was told to wait every few seconds, then for a quarter of an hour, so this stays well under
/// it.
const PUBLISH_GAP: Duration = Duration::from_millis(500);
/// The spacing doubles on a flood wait, up to 20 a minute.
const PUBLISH_GAP_MAX: Duration = Duration::from_secs(3);
/// This long after the last flood wait ended, without another, nothing is spaced again and the
/// next spacing starts from [`PUBLISH_GAP`].
const PUBLISH_CALM: Duration = Duration::from_secs(600);

/// When the next document may be published. Shared by every upload of this storage.
struct PublishPacer {
    /// Where the spacing has got to: a document may go while this is less than a burst ahead.
    next: tokio::time::Instant,
    gap: Duration,
    held_until: tokio::time::Instant,
    /// Set from a flood wait until the calm after its end.
    flooded: Option<tokio::time::Instant>,
}

impl PublishPacer {
    fn new() -> Self {
        let now = tokio::time::Instant::now();
        Self {
            next: now,
            gap: PUBLISH_GAP,
            held_until: now,
            flooded: None,
        }
    }

    /// Take a turn, or say how long until there may be one.
    fn take(&mut self, now: tokio::time::Instant) -> Option<Duration> {
        if self.held_until > now {
            return Some(self.held_until - now);
        }
        if self.flooded.is_some_and(|at| now - at >= PUBLISH_CALM) {
            self.flooded = None;
            self.gap = PUBLISH_GAP;
        }
        self.flooded?;
        // whole durations: a rounded fraction could ask for a wait of nothing, for ever
        let saved = self.gap * (PUBLISH_BURST - 1);
        self.next = self.next.max(now);
        let ahead = self.next - now;
        if ahead > saved {
            return Some(ahead - saved);
        }
        self.next += self.gap;
        None
    }

    /// Telegram asked to wait: nobody publishes until then, and afterwards one at a time.
    fn flood(&mut self, now: tokio::time::Instant, wait: Duration) {
        // the publications already on their way are told about the same wait
        if self.held_until <= now && self.flooded.is_some() {
            self.gap = (self.gap * 2).min(PUBLISH_GAP_MAX);
        }
        self.held_until = self.held_until.max(now + wait);
        self.next = self.held_until + self.gap * (PUBLISH_BURST - 1);
        // the calm counts from the end of the wait: a long one must not use it up
        self.flooded = Some(self.held_until);
    }
}

#[derive(Default)]
struct Retry {
    attempts: u32,
    floods: u32,
    /// Active time spent so far: attempts and the flood waits that fit the budget, not the backoff.
    active: Duration,
}

impl<T: Transport> Inner<T> {
    async fn sleep(&self, d: Duration, cancelable: bool) -> Result<(), StorageError> {
        if cancelable {
            tokio::select! {
                biased;
                () = self.cancel.cancelled() => Err(transient("cancelled")),
                () = tokio::time::sleep(d) => Ok(()),
            }
        } else {
            tokio::time::sleep(d).await;
            Ok(())
        }
    }

    /// Decide what to do about `e`: sleep and return `Ok` to retry, or an error to give up.
    async fn recover(
        &self,
        e: &TgError,
        op: &str,
        st: &mut Retry,
        cancelable: bool,
    ) -> Result<(), StorageError> {
        if cancelable && self.cancel.is_cancelled() {
            return Err(transient("cancelled"));
        }
        // The server lost a part: the stream is gone here, so the core must re-send the whole part.
        if e.is_missing_part() {
            return Err(transient(format!("a file part went missing: {e}")));
        }
        match classify(e) {
            Action::Flood(secs) => {
                let wait = Duration::from_secs(u64::from(secs));
                st.floods += 1;
                // the upload chunks count their own; these are met only here
                if op.starts_with("get_message") || op == "publish" {
                    self.t.note_flood_wait(wait);
                }
                if op == "publish" {
                    self.pacer
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .flood(tokio::time::Instant::now(), wait);
                }
                {
                    let until = tokio::time::Instant::now() + wait;
                    let mut latest = self
                        .waiting_until
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    *latest = (*latest).max(Some(until));
                }
                if wait > self.cfg.flood_cap || st.floods > self.cfg.max_floods {
                    return Err(StorageError::transient_after(
                        format!("flood wait of {secs} s: {e}"),
                        wait.saturating_add(Duration::from_secs(1)),
                    ));
                }
                // The wait is Telegram's, not work the operation can do faster. Giving up before it
                // ends only spends the caller's attempts on refusals, so a wait that does not fit
                // the budget is sat out too, and the budget starts over once it has passed.
                if st.active + wait > self.cfg.operation_deadline {
                    st.active = Duration::ZERO;
                } else {
                    st.active += wait;
                }
                // the only long wait with nothing in flight and no timeout: say so in the log
                tracing::warn!(
                    "Telegram asked to wait {secs} s on {op}; the request is sent again after it"
                );
                self.sleep(wait + jitter(1000), cancelable).await
            }
            Action::RetryNow => {
                st.attempts += 1;
                if st.attempts > self.cfg.max_retries {
                    return Err(transient(e.to_string()));
                }
                let exp = self.cfg.backoff_base * 2u32.saturating_pow(st.attempts - 1);
                self.sleep(exp.min(self.cfg.backoff_max) + jitter(250), cancelable)
                    .await
            }
            Action::ReauthDc => Err(permanent(format!(
                "authorization lost on a data center: {e}"
            ))),
            Action::FileMigrate(_) | Action::RefreshFileReference | Action::Fatal => {
                Err(permanent(e.to_string()))
            }
        }
    }

    /// Run a metadata call with the retry policy above; each attempt gets `call_timeout`.
    async fn call<R, F, Fut>(&self, op: &'static str, f: F) -> Result<R, StorageError>
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = Result<R, TgError>>,
    {
        self.call_with_timeout(op, Some(self.cfg.call_timeout), None, f)
            .await
    }

    /// Run a call with the retry policy above. An attempt that gets no answer within `timeout`
    /// is logged with `op` and sent again; `None` leaves the attempt untimed (the caller bounds it).
    async fn call_with_timeout<R, F, Fut>(
        &self,
        op: &'static str,
        timeout: Option<Duration>,
        sync_gate: Option<&SyncSendGate>,
        mut f: F,
    ) -> Result<R, StorageError>
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = Result<R, TgError>>,
    {
        let mut st = Retry::default();
        loop {
            self.check_deadline(op, &st)?;
            let remaining = self.cfg.operation_deadline - st.active;
            let started = tokio::time::Instant::now();
            let attempt = async {
                let request = async {
                    if let Some(gate) = sync_gate {
                        gate.run(&mut f)
                            .await
                            .unwrap_or_else(|| Err(TgError::Other("sync is disabled".into())))
                    } else {
                        f().await
                    }
                };
                // an attempt never runs past the operation's deadline
                let Some(limit) = timeout.map(|t| t.min(remaining)) else {
                    return request.await;
                };
                match tokio::time::timeout(limit, request).await {
                    Ok(result) => result,
                    Err(_) => {
                        tracing::warn!("{op} got no answer within {limit:?}; sending it again");
                        self.t.main_call_stalled();
                        Err(TgError::Io(format!("{op} got no answer within {limit:?}")))
                    }
                }
            };
            let response = tokio::select! {
                biased;
                () = self.cancel.cancelled() => return Err(transient("cancelled")),
                response = attempt => response,
            };
            st.active += started.elapsed();
            match response {
                Ok(v) => return Ok(v),
                Err(e) => self.recover(&e, op, &mut st, true).await?,
            }
        }
    }

    /// Give up with a transient error once an operation has used its active-time deadline.
    fn check_deadline(&self, op: &str, st: &Retry) -> Result<(), StorageError> {
        if st.active >= self.cfg.operation_deadline {
            return Err(transient(format!(
                "{op} used its {:?} active-time deadline; it is tried again later",
                self.cfg.operation_deadline
            )));
        }
        Ok(())
    }

    /// After RANDOM_ID_DUPLICATE the document exists; find it by its marker. A search can lag
    /// behind the publication, so an empty answer is asked again a few times with a growing wait
    /// before the part is given back to the queue (which would send the whole file again).
    async fn find_published(
        &self,
        channel: ChannelRef,
        expect: &Publication<'_>,
    ) -> Result<Message, StorageError> {
        for lookup in 0..MARKER_LOOKUPS {
            let found = self
                .call("find_document_by_marker", || {
                    self.t.find_document_by_marker(channel, expect.marker)
                })
                .await?;
            // Only a document whose whole caption and size are ours is taken. Others carrying
            // the marker word are left alone: they are not proven to be ours, so never deleted.
            if let Some(message) = found.iter().find(|m| expect.is_ours(m)) {
                return Ok(message.clone());
            }
            for other in found.iter().filter(|m| !expect.is_ours(m)) {
                tracing::warn!(
                    "message {} carries marker {} but not our caption; left alone",
                    other.id,
                    expect.marker
                );
            }
            if lookup + 1 < MARKER_LOOKUPS {
                let wait = self.cfg.backoff_base * 2u32.pow(lookup + 1);
                self.sleep(wait.min(self.cfg.backoff_max), true).await?;
            }
        }
        Err(transient(format!(
            "Telegram reported a duplicate publication but marker {} is not searchable yet",
            expect.marker
        )))
    }

    /// The drive is shutting down while a publication may be in flight: ask once (bounded, no
    /// retries, nothing sent again) whether it was accepted, and report it if so.
    async fn settle_cancelled(
        &self,
        channel: ChannelRef,
        expect: &Publication<'_>,
    ) -> Result<Message, StorageError> {
        let lookup = self.t.find_document_by_marker(channel, expect.marker);
        let found = tokio::time::timeout(self.cfg.call_timeout, lookup)
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();
        if let Some(message) = found.into_iter().find(|m| expect.is_ours(m)) {
            return Ok(message);
        }
        Err(transient("cancelled"))
    }

    /// Wait for a turn to publish; cancellation is left to the caller to notice.
    async fn publish_turn(&self) {
        loop {
            let wait = self
                .pacer
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take(tokio::time::Instant::now());
            let Some(wait) = wait else { return };
            if self.sleep(wait, true).await.is_err() {
                return;
            }
        }
    }

    /// Once a publish request is dispatched, wait for its result and retry with the same
    /// Telegram random_id so a lost response cannot turn into a second document.
    async fn publish<F, Fut>(
        &self,
        channel: ChannelRef,
        expect: &Publication<'_>,
        sync_gate: Option<&SyncSendGate>,
        mut f: F,
    ) -> Result<Message, StorageError>
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = Result<Message, TgError>>,
    {
        if self.cancel.is_cancelled() {
            return Err(transient("cancelled"));
        }
        let marker = expect.marker;
        let mut st = Retry::default();
        loop {
            // outside the attempt: waiting for a turn is neither a timeout nor active time
            self.publish_turn().await;
            if self.cancel.is_cancelled() {
                return self.settle_cancelled(channel, expect).await;
            }
            self.check_deadline("publication", &st)?;
            let timeout = self
                .cfg
                .publish_timeout
                .min(self.cfg.operation_deadline - st.active);
            let started = tokio::time::Instant::now();
            let request = async {
                if let Some(gate) = sync_gate {
                    gate.run(&mut f)
                        .await
                        .unwrap_or_else(|| Err(TgError::Other("sync is disabled".into())))
                } else {
                    f().await
                }
            };
            let attempt = tokio::select! {
                biased;
                () = self.cancel.cancelled() => None,
                result = tokio::time::timeout(timeout, request) => Some(result),
            };
            let Some(attempt) = attempt else {
                return self.settle_cancelled(channel, expect).await;
            };
            st.active += started.elapsed();
            let result = match attempt {
                Ok(result) => result,
                Err(_) => {
                    tracing::warn!(
                        "publication {marker} got no answer within {timeout:?}; sending it again with the same random_id"
                    );
                    self.t.main_call_stalled();
                    Err(TgError::Io(format!(
                        "publication {marker} got no answer within {timeout:?}"
                    )))
                }
            };
            match result {
                Ok(value) => return Ok(value),
                Err(TgError::Rpc {
                    code: 500, name, ..
                }) if name == "RANDOM_ID_DUPLICATE" => {
                    return self.find_published(channel, expect).await;
                }
                // Cancelling a wait is safe: a publication that was accepted is found by its
                // marker afterwards, and nothing is sent again.
                Err(error) => {
                    if let Err(e) = self.recover(&error, "publish", &mut st, true).await {
                        if self.cancel.is_cancelled() {
                            return self.settle_cancelled(channel, expect).await;
                        }
                        return Err(e);
                    }
                }
            }
        }
    }

    #[cfg(test)]
    fn cached(&self, channel: ChannelRef, id: i32) -> Option<DocRef> {
        self.cached_from(MessageSource::Channel(channel), id)
    }

    fn cached_from(&self, source: MessageSource, id: i32) -> Option<DocRef> {
        self.docs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&(source, id))
            .cloned()
    }

    fn remember(&self, channel: ChannelRef, id: i32, doc: DocRef) {
        self.remember_from(MessageSource::Channel(channel), id, doc);
    }

    fn remember_from(&self, source: MessageSource, id: i32, doc: DocRef) {
        let mut docs = self.docs.lock().unwrap_or_else(PoisonError::into_inner);
        if docs.len() > 50_000 {
            docs.clear();
        }
        docs.insert((source, id), doc);
    }

    /// Re-read the message to get its document and a fresh file reference.
    async fn refresh_from(&self, source: MessageSource, id: i32) -> Result<DocRef, StorageError> {
        let msg = match source {
            MessageSource::Channel(channel) => {
                self.call("get_message", || self.t.get_message(channel, id))
                    .await?
            }
            MessageSource::Dialog(dialog) => {
                self.call("get_dialog_message", || {
                    self.t.get_dialog_message(dialog, id)
                })
                .await?
            }
        };
        let doc = msg
            .and_then(|m| m.doc)
            .ok_or_else(|| permanent(format!("message {id} is gone or has no document")))?;
        self.remember_from(source, id, doc.clone());
        Ok(doc)
    }

    /// Make data center `dc` accept the account: its authorization is copied once, and copied
    /// again only when `reimport` says the last copy did not take.
    async fn authorize_dc(&self, dc: i32, reimport: bool) -> Result<(), StorageError> {
        let mut imported = self.dc_auth.lock().await;
        if imported.contains(&dc) && !reimport {
            return Ok(());
        }
        self.call("import_authorization", || self.t.import_authorization(dc))
            .await?;
        imported.insert(dc);
        Ok(())
    }

    async fn doc_from(&self, source: MessageSource, id: i32) -> Result<DocRef, StorageError> {
        match self.cached_from(source, id) {
            Some(d) => Ok(d),
            None => self.refresh_from(source, id).await,
        }
    }
}

async fn fetch_cell_into<T: Transport>(
    inner: Arc<Inner<T>>,
    source: MessageSource,
    id: i32,
    fetch: ranges::Fetch,
    output: &mut [u8],
) -> Result<(), StorageError> {
    if output.len() != fetch.take {
        return Err(permanent("download output slice has the wrong length"));
    }
    #[cfg(test)]
    let _task = DownloadTaskProbe::begin();
    let (mut st, mut refreshed, mut migrations, mut reauths) = (Retry::default(), false, 0, 0);
    let mut doc = inner.doc_from(source, id).await?;
    let mut dc = None;
    // a getFile the server never answers is cut at this time and sent again, like the metadata calls
    let timeout = crate::lanes::scaled_for_chunk(inner.cfg.call_timeout, fetch.limit as usize);
    loop {
        inner.check_deadline("get_file", &st)?;
        let limit_now = timeout.min(inner.cfg.operation_deadline - st.active);
        let started = tokio::time::Instant::now();
        let response = tokio::select! {
            biased;
            () = inner.cancel.cancelled() => return Err(transient("cancelled")),
            response = tokio::time::timeout(
                limit_now,
                inner.t.get_file_into(
                    &doc,
                    dc,
                    fetch.offset,
                    fetch.limit as u32,
                    fetch.skip,
                    output,
                ),
            ) => {
                response.unwrap_or_else(|_| {
                    tracing::warn!("get_file got no answer within {limit_now:?}; sending it again");
                    inner.t.main_call_stalled();
                    Err(TgError::Io(format!("get_file got no answer within {limit_now:?}")))
                })
            }
        };
        st.active += started.elapsed();
        match response {
            Ok(copied) if copied == output.len() => return Ok(()),
            Ok(_) => return Err(permanent("Telegram returned a short block")),
            Err(e) => match classify(&e) {
                Action::FileMigrate(d) if migrations < 3 => {
                    migrations += 1;
                    dc = Some(d);
                    doc.dc = d;
                    inner.remember_from(source, id, doc.clone());
                }
                Action::RefreshFileReference if !refreshed => {
                    refreshed = true;
                    doc = inner.refresh_from(source, id).await?;
                    // the refetched document names its data center; an explicit one from before is stale
                    dc = None;
                }
                // the data center does not know the account: copy our authorization there. A second
                // refusal after a fresh copy is final.
                Action::ReauthDc if reauths < 2 => {
                    inner
                        .authorize_dc(dc.unwrap_or(doc.dc), reauths == 1)
                        .await?;
                    reauths += 1;
                }
                _ => inner.recover(&e, "get_file", &mut st, true).await?,
            },
        }
    }
}

fn spawn_fetch<'a, T: Transport>(
    tasks: &mut FuturesUnordered<BoxFuture<'a, Result<(), StorageError>>>,
    inner: Arc<Inner<T>>,
    source: MessageSource,
    message: i32,
    fetch: ranges::Fetch,
    output: &'a mut [u8],
) {
    tasks.push(Box::pin(fetch_cell_into(
        inner, source, message, fetch, output,
    )));
}

async fn upload_part<T: Transport>(
    inner: Arc<Inner<T>>,
    file_id: i64,
    idx: u32,
    total: u32,
    big: bool,
    bytes: Arc<Vec<u8>>,
    sync_gate: Option<SyncSendGate>,
) -> Result<(), StorageError> {
    // A full chunk gets extra time, and the clock only runs while nothing is answered at all:
    // a chunk queued behind many others on a slow uplink is slow, not stuck.
    let timeout = crate::lanes::scaled_for_chunk(inner.cfg.chunk_timeout, bytes.len());
    let len = bytes.len() as u64;
    inner
        .call_with_timeout("save_file_part", None, sync_gate.as_ref(), || {
            let (inner, payload) = (inner.clone(), bytes.clone());
            async move {
                // A silent request is given up after `timeout`; `call` then retries the chunk.
                let sent = inner
                    .t
                    .save_file_part_shared(file_id, idx, total, big, payload);
                match crate::lanes::answer_within(&inner.chunk_progress, timeout, sent).await {
                    Some(result) => result,
                    None => {
                        tracing::warn!(
                            "chunk {idx} of {total} got no answer within {timeout:?}; sending it again"
                        );
                        Err(TgError::Io(format!(
                            "chunk {idx} got no answer within {timeout:?}"
                        )))
                    }
                }
            }
        })
        .await?;
    inner.uploaded_bytes.fetch_add(len, Ordering::Relaxed);
    Ok(())
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// What a publication we sent must look like once Telegram stores it. A marker word alone
/// proves nothing: anyone can copy it into a caption, so a candidate is ours only when its whole
/// caption and its size match.
struct Publication<'a> {
    marker: &'a str,
    caption: &'a str,
    len: u64,
}

impl Publication<'_> {
    fn is_ours(&self, message: &Message) -> bool {
        message.doc.as_ref().is_some_and(|doc| doc.size == self.len)
            && message
                .text
                .split_ascii_whitespace()
                .eq(self.caption.split_ascii_whitespace())
    }
}

fn stable_upload_value(id: UploadId, purpose: &str) -> i64 {
    let mut hash = blake3::Hasher::new_derive_key("telefs telegram upload value v1");
    hash.update(purpose.as_bytes());
    hash.update(id.as_bytes());
    let digest = hash.finalize();
    let value = i64::from_le_bytes(
        digest.as_bytes()[..8]
            .try_into()
            .expect("fixed digest length"),
    );
    if value == 0 { 1 } else { value }
}

impl<T: Transport> TelegramStorage<T> {
    pub fn new(
        transport: Arc<T>,
        channel: ChannelRef,
        cfg: StorageConfig,
        cancel: CancellationToken,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                t: transport,
                channel,
                cfg,
                premium: AtomicBool::new(false),
                held: AtomicBool::new(false),
                newer_list: AtomicU8::default(),
                looks_from: Mutex::default(),
                docs: Mutex::default(),
                routes: Mutex::new(Routing {
                    folders: HashMap::new(),
                    allowed: HashSet::from([channel]),
                    synced: HashSet::new(),
                    synced_file: None,
                    allowed_dialogs: HashSet::new(),
                }),
                cancel,
                chunk_progress: crate::lanes::Progress::default(),
                waiting_until: Mutex::default(),
                pacer: Mutex::new(PublishPacer::new()),
                uploaded_bytes: Default::default(),
                dc_auth: tokio::sync::Mutex::new(HashSet::new()),
            }),
        }
    }

    pub fn channel(&self) -> ChannelRef {
        self.inner.channel
    }

    /// Replace the per-folder upload routes and the set of channels whose existing references
    /// are permitted. The primary drive channel is always retained.
    pub fn configure_routes(
        &self,
        folder_channels: &std::collections::BTreeMap<String, ChannelRoute>,
        known_channels: &[ChannelRef],
    ) {
        let mut folders = HashMap::new();
        let mut allowed = HashSet::from([self.inner.channel]);
        for (folder, channel) in folder_channels {
            let key = channel.node_id.map_or_else(
                || telefs_core::path::name_key(folder),
                |node_id| format!("node:{node_id}"),
            );
            folders.insert(key, channel.channel);
            allowed.insert(channel.channel);
        }
        allowed.extend(known_channels.iter().copied());
        let mut routes = self
            .inner
            .routes
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        routes.folders = folders;
        routes.allowed = allowed;
    }

    /// Keep the channels learned from sync in `file`, starting with those already there. Only a
    /// missing file is an empty list: after a failed read the file is left alone.
    pub fn remember_synced_channels(&self, file: PathBuf) -> std::io::Result<()> {
        let saved: Vec<ChannelRef> = match std::fs::read(&file) {
            Ok(bytes) => serde_json::from_slice(&bytes)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e),
        };
        let mut routes = self
            .inner
            .routes
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        routes.synced.extend(saved);
        routes.synced_file = Some(file);
        Ok(())
    }

    /// Permit reading channels that another PC's synced files live in. Saved before it returns,
    /// so the caller may then record that it has read those files' entries.
    pub fn learn_channels(
        &self,
        channels: impl IntoIterator<Item = ChannelRef>,
    ) -> std::io::Result<()> {
        let mut routes = self
            .inner
            .routes
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut synced = routes.synced.clone();
        synced.extend(
            channels
                .into_iter()
                .filter(|channel| *channel != self.inner.channel),
        );
        if synced.len() == routes.synced.len() {
            return Ok(());
        }
        if let Some(file) = &routes.synced_file {
            let mut list: Vec<_> = synced.iter().copied().collect();
            list.sort_by_key(|channel| channel.id);
            let tmp = file.with_extension("json.tmp");
            telefs_core::write_synced(&tmp, &serde_json::to_vec(&list)?)?;
            std::fs::rename(&tmp, file)?;
        }
        routes.synced = synced;
        Ok(())
    }

    /// The channels learned from sync, for a backup to carry to another PC.
    pub fn synced_channels(&self) -> Vec<ChannelRef> {
        let routes = self
            .inner
            .routes
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut list: Vec<_> = routes.synced.iter().copied().collect();
        list.sort_by_key(|channel| channel.id);
        list
    }

    /// Replace the account-local dialog IDs that may back read-only imported files.
    pub fn configure_dialog_views(&self, dialogs: &[i64]) {
        let mut routes = self
            .inner
            .routes
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        routes.allowed_dialogs = dialogs.iter().copied().collect();
    }

    fn route_for(&self, folder: Option<&str>) -> ChannelRef {
        let routes = self
            .inner
            .routes
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        folder
            .and_then(|namespace| {
                if let Some((node_id, name)) = namespace
                    .strip_prefix("node:")
                    .and_then(|rest| rest.split_once('|'))
                {
                    routes
                        .folders
                        .get(&format!("node:{node_id}"))
                        .or_else(|| routes.folders.get(&telefs_core::path::name_key(name)))
                } else {
                    routes.folders.get(&telefs_core::path::name_key(namespace))
                }
            })
            .copied()
            .unwrap_or(self.inner.channel)
    }

    fn allows(&self, channel: ChannelRef) -> bool {
        let routes = self
            .inner
            .routes
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        routes.allowed.contains(&channel) || routes.synced.contains(&channel)
    }

    fn allows_dialog(&self, dialog: i64) -> bool {
        self.inner
            .routes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .allowed_dialogs
            .contains(&dialog)
    }

    /// Ask Telegram whether the account is premium (8000 parts instead of 4000).
    /// The answer only raises the part limit, so a probe with no answer gives up after one call
    /// While held, every operation a mounted volume asks for fails as transient without a
    /// Telegram request: for a drive mounted before its saved login is confirmed.
    pub fn set_held(&self, held: bool) {
        self.inner.held.store(held, Ordering::SeqCst);
    }

    fn check_held(&self) -> Result<(), StorageError> {
        if self.inner.held.load(Ordering::SeqCst) {
            return Err(transient("waiting for the saved login to be confirmed"));
        }
        Ok(())
    }

    /// timeout and the default limit stays: the mount does not wait for it.
    pub async fn detect_premium(&self) -> Result<bool, TgError> {
        let limit = self.inner.cfg.call_timeout;
        let p = tokio::select! {
            biased;
            () = self.inner.cancel.cancelled() => return Err(TgError::Other("cancelled".into())),
            result = tokio::time::timeout(limit, self.inner.t.is_premium()) => match result {
                Ok(result) => result?,
                Err(_) => {
                    self.inner.t.main_call_stalled();
                    return Err(TgError::Io(format!("premium detection got no answer within {limit:?}")));
                }
            },
        };
        self.inner.premium.store(p, Ordering::Relaxed);
        Ok(p)
    }

    /// Upload `len` bytes from `data` as one document message tagged with `kind`.
    /// Returns the message and the blake3 of the content.
    pub async fn put_tagged<R: AsyncRead + Send + Unpin>(
        &self,
        kind: &str,
        len: u64,
        data: R,
    ) -> Result<(Message, [u8; 32]), StorageError> {
        let upload_id = UploadId::new_random().map_err(|e| permanent(e.to_string()))?;
        self.put_tagged_with_id(self.inner.channel, kind, len, data, upload_id)
            .await
    }

    pub(crate) async fn put_tagged_with_id<R: AsyncRead + Send + Unpin>(
        &self,
        channel: ChannelRef,
        kind: &str,
        len: u64,
        data: R,
        upload_id: UploadId,
    ) -> Result<(Message, [u8; 32]), StorageError> {
        self.put_tagged_with_id_gated(channel, kind, len, data, upload_id, None)
            .await
    }

    pub(crate) async fn put_sync_record_with_id<R: AsyncRead + Send + Unpin>(
        &self,
        channel: ChannelRef,
        kind: &str,
        len: u64,
        data: R,
        upload_id: UploadId,
        sync_gate: &SyncSendGate,
    ) -> Result<(Message, [u8; 32]), StorageError> {
        self.put_tagged_with_id_gated(channel, kind, len, data, upload_id, Some(sync_gate.clone()))
            .await
    }

    async fn put_tagged_with_id_gated<R: AsyncRead + Send + Unpin>(
        &self,
        channel: ChannelRef,
        kind: &str,
        len: u64,
        mut data: R,
        upload_id: UploadId,
        sync_gate: Option<SyncSendGate>,
    ) -> Result<(Message, [u8; 32]), StorageError> {
        let inner = &self.inner;
        if len == 0 {
            return Err(permanent("Telegram cannot store an empty part"));
        }
        let premium = inner.premium.load(Ordering::Relaxed);
        let total = ranges::upload_parts(len, premium).ok_or_else(|| {
            permanent(format!(
                "part of {len} bytes exceeds the limit of {} bytes",
                ranges::max_file_size(premium)
            ))
        })?;
        let big = len > BIG_FILE;
        let file_id = stable_upload_value(upload_id, "file");
        let random_id = stable_upload_value(upload_id, "random");

        let slots = Arc::new(Semaphore::new(inner.cfg.upload_parallelism.max(1)));
        let upload_slots = inner.t.upload_slots();
        let adaptive_window = inner.t.adaptive_upload_window();
        let mut tasks = JoinSet::new();
        let mut hasher = blake3::Hasher::new();
        let mut failure = None;
        for idx in 0..total {
            let size = PART_SIZE.min(len - u64::from(idx) * PART_SIZE) as usize;
            // wait for a free slot *before* reading: memory stays bounded by the parallelism
            let permit_started = std::time::Instant::now();
            let permit = slots
                .clone()
                .acquire_owned()
                .await
                .map_err(|_| transient("cancelled"))?;
            let payload_charge = (size as u64).saturating_mul(2);
            let payload_ram = if let Some(budget) = &inner.cfg.upload_ram_budget {
                if payload_charge > budget.limit() {
                    return Err(permanent(format!(
                        "one Telegram upload chunk needs {payload_charge} bytes of the shared RAM budget"
                    )));
                }
                tokio::select! {
                    reservation = budget.reserve_owned_wait(payload_charge) => {
                        Some(reservation.ok_or_else(|| transient("upload RAM reservation was cancelled"))?)
                    }
                    () = inner.cancel.cancelled() => return Err(transient("cancelled")),
                }
            } else {
                None
            };
            let upload_permit = upload_slots
                .clone()
                .acquire_owned()
                .await
                .map_err(|_| transient("cancelled"))?;
            let adaptive_permit = adaptive_window.clone().acquire_owned().await;
            inner.t.record_chunk_permit_wait(permit_started.elapsed());
            while let Some(done) = tasks.try_join_next() {
                if let Err(e) = done.map_err(|e| transient(e.to_string())).and_then(|r| r) {
                    failure = Some(e);
                }
            }
            if failure.is_some() || inner.cancel.is_cancelled() {
                break;
            }
            let mut buf = vec![0u8; size];
            if let Err(e) = data.read_exact(&mut buf).await {
                failure = Some(if e.kind() == std::io::ErrorKind::UnexpectedEof {
                    permanent("the part stream is shorter than announced")
                } else {
                    transient(format!("reading the part: {e}"))
                });
                break;
            }
            hasher.update(&buf);
            let bytes = Arc::new(buf);
            let inner = inner.clone();
            let sync_gate = sync_gate.clone();
            tasks.spawn(async move {
                let r = upload_part(inner, file_id, idx, total, big, bytes, sync_gate).await;
                drop(adaptive_permit);
                drop(upload_permit);
                drop(permit);
                drop(payload_ram);
                r
            });
        }
        // A part that failed is not finished: the chunks still in flight are aborted, not retried
        // to the end, so their memory and permits are released now.
        if failure.is_some() {
            tasks.abort_all();
        }
        while let Some(done) = tasks.join_next().await {
            if let Err(e) = done.map_err(|e| transient(e.to_string())).and_then(|r| r) {
                failure.get_or_insert(e);
                tasks.abort_all();
            }
        }
        if let Some(e) = failure {
            return Err(e);
        }
        if inner.cancel.is_cancelled() {
            return Err(transient("cancelled"));
        }

        let b3 = *hasher.finalize().as_bytes();
        let marker = upload_marker(&upload_id);
        let caption = format!(
            "{CAPTION_TAG} kind={kind} id={} b3={} {marker}",
            hex(&file_id.to_le_bytes()),
            hex(&b3)
        );
        let name = format!("{}.bin", hex(&file_id.to_le_bytes()));
        let up = DocumentUpload {
            channel,
            file_id,
            random_id,
            total_parts: total,
            big,
            name: &name,
            caption: &caption,
        };
        let expect = Publication {
            marker: &marker,
            caption: &caption,
            len,
        };
        let msg = inner
            .publish(channel, &expect, sync_gate.as_ref(), || {
                inner.t.send_document(up)
            })
            .await?;
        match &msg.doc {
            Some(doc) if doc.size == len => {
                inner.remember(channel, msg.id, doc.clone());
                Ok((msg, b3))
            }
            _ => {
                let ids = [msg.id];
                let _ = inner
                    .call_with_timeout(
                        "delete_messages",
                        Some(inner.cfg.call_timeout),
                        sync_gate.as_ref(),
                        || inner.t.delete_messages(channel, &ids),
                    )
                    .await;
                Err(permanent("Telegram stored a document of a different size"))
            }
        }
    }

    /// Download `[offset, offset + len)` of a message's document.
    pub async fn read_range(
        &self,
        message: i32,
        offset: u64,
        len: u64,
    ) -> Result<Vec<u8>, StorageError> {
        self.read_range_from(
            MessageSource::Channel(self.inner.channel),
            message,
            offset,
            len,
        )
        .await
    }

    async fn read_range_from(
        &self,
        source: MessageSource,
        message: i32,
        offset: u64,
        len: u64,
    ) -> Result<Vec<u8>, StorageError> {
        let inner = &self.inner;
        let doc = inner.doc_from(source, message).await?;
        if offset.checked_add(len).is_none_or(|end| end > doc.size) {
            return Err(permanent("range out of bounds"));
        }
        let plan = plan_fetches(offset, len, doc.size);
        let parallelism = inner.cfg.download_parallelism.max(1);
        let mut output = vec![0; usize::try_from(len).map_err(|_| permanent("range too large"))?];
        let mut output_slices = Vec::with_capacity(plan.len());
        let mut remaining = output.as_mut_slice();
        for fetch in &plan {
            let (slice, tail) = remaining.split_at_mut(fetch.take);
            output_slices.push(slice);
            remaining = tail;
        }
        if !remaining.is_empty() {
            return Err(permanent("download cells do not cover the requested range"));
        }

        let mut tasks = FuturesUnordered::<BoxFuture<'_, Result<(), StorageError>>>::new();
        let mut fetches = plan.into_iter();
        let mut slices = output_slices.into_iter();
        for _ in 0..parallelism {
            let (Some(fetch), Some(slice)) = (fetches.next(), slices.next()) else {
                break;
            };
            spawn_fetch(&mut tasks, inner.clone(), source, message, fetch, slice);
        }
        while let Some(done) = tasks.next().await {
            done?;
            if let (Some(fetch), Some(slice)) = (fetches.next(), slices.next()) {
                spawn_fetch(&mut tasks, inner.clone(), source, message, fetch, slice);
            }
        }
        drop(tasks);
        drop(slices);
        Ok(output)
    }

    /// Read a snapshot after refreshing its message metadata so callers can distinguish a
    /// genuinely missing or truncated document from authorization and transport failures.
    pub(crate) async fn read_snapshot_range(
        &self,
        message: i32,
        offset: u64,
        len: u64,
    ) -> Result<Vec<u8>, SnapshotReadError> {
        let inner = &self.inner;
        let msg = inner
            .call("get_message", || {
                inner.t.get_message(inner.channel, message)
            })
            .await
            .map_err(SnapshotReadError::Storage)?;
        let doc = msg
            .and_then(|m| m.doc)
            .ok_or(SnapshotReadError::MissingDocument)?;
        let end = offset
            .checked_add(len)
            .ok_or_else(|| SnapshotReadError::Storage(permanent("range end overflows")))?;
        if doc.size < end {
            return Err(SnapshotReadError::ShortDocument);
        }
        inner.remember(inner.channel, message, doc);
        self.read_range(message, offset, len)
            .await
            .map_err(SnapshotReadError::Storage)
    }

    pub(crate) fn transport(&self) -> &Arc<T> {
        &self.inner.t
    }

    fn own_message(&self, r: &RemoteRef) -> Result<(ChannelRef, i32), StorageError> {
        let (channel, message) =
            decode_ref(r).ok_or_else(|| permanent("malformed remote reference"))?;
        if !self.allows(channel) {
            return Err(permanent("the reference points to an unconfigured channel"));
        }
        Ok((channel, message))
    }

    /// Delete a message we wrote (checked by its caption tag). Missing messages are fine.
    pub async fn delete_message(&self, message: i32) -> Result<(), StorageError> {
        self.delete_message_from(self.inner.channel, message).await
    }

    async fn delete_message_from(
        &self,
        channel: ChannelRef,
        message: i32,
    ) -> Result<(), StorageError> {
        let inner = &self.inner;
        let msg = inner
            .call("get_message", || inner.t.get_message(channel, message))
            .await?;
        let Some(msg) = msg else { return Ok(()) };
        let ids = [message];
        if !msg.text.starts_with(CAPTION_TAG) {
            return Err(permanent(
                "refusing to delete a message that TeleFS did not write",
            ));
        }
        inner
            .call("delete_messages", || inner.t.delete_messages(channel, &ids))
            .await?;
        inner
            .docs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&(MessageSource::Channel(channel), message));
        Ok(())
    }
}

impl<T: Transport> TelegramStorage<T> {
    /// One search of every channel this drive may write to, for the part's marker.
    async fn search_part(&self, id: UploadId) -> Result<PartSearch, StorageError> {
        let marker = format!("tfspub{}", hex(id.as_bytes()));
        // The folder routes may have changed since the attempt, so look in every channel this
        // drive may write to: the primary one first, then the routed ones.
        let mut channels = vec![self.inner.channel];
        {
            let routes = self
                .inner
                .routes
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let mut routed: Vec<ChannelRef> = routes
                .allowed
                .iter()
                .copied()
                .filter(|channel| *channel != self.inner.channel)
                .collect();
            routed.sort_by_key(|channel| channel.id);
            channels.extend(routed);
        }
        // The first channel that refuses the search does not end it: the part may be in another.
        let mut refused = None;
        for channel in channels {
            let found = match self
                .inner
                .call("find_document_by_marker", || {
                    self.inner.t.find_document_by_marker(channel, &marker)
                })
                .await
            {
                Ok(found) => found,
                Err(e) => {
                    tracing::warn!("searching channel {} for {marker} failed: {e}", channel.id);
                    refused.get_or_insert(e);
                    continue;
                }
            };
            // Only a part's own caption counts. This lookup does not know the part's size or
            // hash, so it cannot check them the way a publication does.
            if let Some(message) = found.into_iter().find(|m| {
                m.doc.is_some() && {
                    let mut words = m.text.split_ascii_whitespace();
                    words.next() == Some(CAPTION_TAG) && words.next() == Some("kind=part")
                }
            }) {
                return Ok(PartSearch::Found(encode_ref(channel, message.id)));
            }
        }
        // Absence is only proven when every channel answered. A channel that refused us (revoked
        // access, say) leaves the part unaccounted for, so the caller must ask again later.
        if let Some(e) = refused {
            return Ok(PartSearch::Unknown(transient(format!(
                "upload marker {marker} could not be searched in every channel: {e}"
            ))));
        }
        Ok(PartSearch::Absent(marker))
    }
}

impl<T: Transport> RemoteStorage for TelegramStorage<T> {
    fn max_part_size(&self) -> u64 {
        ranges::max_file_size(self.inner.premium.load(Ordering::Relaxed))
    }

    fn wait_remaining(&self) -> Option<Duration> {
        let until = *self
            .inner
            .waiting_until
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let own = until.map_or(Duration::ZERO, |until| {
            until.saturating_duration_since(tokio::time::Instant::now())
        });
        Some(own.max(self.inner.t.flood_wait_remaining())).filter(|left| !left.is_zero())
    }

    fn upload_chunks_per_part(&self) -> usize {
        self.inner.cfg.upload_parallelism.max(1)
    }

    fn upload_chunk_size(&self) -> u64 {
        PART_SIZE
    }

    fn uploaded_bytes(&self) -> Option<u64> {
        Some(self.inner.uploaded_bytes.load(Ordering::Relaxed))
    }

    fn max_upload_chunk_window(&self) -> usize {
        crate::lanes::MAX_UPLOAD_CHUNKS_IN_FLIGHT
    }

    async fn put_part<R: AsyncRead + Send + Unpin>(
        &self,
        len: u64,
        data: R,
    ) -> Result<RemoteRef, StorageError> {
        self.put_part_to(None, len, data).await
    }

    async fn put_part_to<R: AsyncRead + Send + Unpin>(
        &self,
        namespace: Option<String>,
        len: u64,
        data: R,
    ) -> Result<RemoteRef, StorageError> {
        let upload_id = UploadId::new_random().map_err(|e| permanent(e.to_string()))?;
        self.put_part_with_id_to(namespace, upload_id, len, data)
            .await
    }

    async fn put_part_with_id<R: AsyncRead + Send + Unpin>(
        &self,
        id: UploadId,
        len: u64,
        data: R,
    ) -> Result<RemoteRef, StorageError> {
        self.put_part_with_id_to(None, id, len, data).await
    }

    fn same_destination(&self, a: Option<&str>, b: Option<&str>) -> bool {
        self.route_for(a) == self.route_for(b)
    }

    async fn put_part_with_id_to<R: AsyncRead + Send + Unpin>(
        &self,
        namespace: Option<String>,
        id: UploadId,
        len: u64,
        data: R,
    ) -> Result<RemoteRef, StorageError> {
        self.check_held()?;
        self.check_newer()?;
        let channel = self.route_for(namespace.as_deref());
        let (msg, _) = self
            .put_tagged_with_id(channel, "part", len, data, id)
            .await?;
        Ok(encode_ref(channel, msg.id))
    }

    async fn forward_part(
        &self,
        namespace: Option<String>,
        source: &RemoteRef,
        len: u64,
        id: UploadId,
    ) -> Result<Option<RemoteRef>, StorageError> {
        self.check_newer()?;
        let Some((from, message)) = decode_ref(source) else {
            return Ok(None);
        };
        let to = self.route_for(namespace.as_deref());
        if to == from || !self.allows(from) {
            return Ok(None);
        }
        let held = self
            .inner
            .doc_from(MessageSource::Channel(from), message)
            .await?;
        if held.size != len {
            return Err(permanent(format!(
                "message {message} holds more than this part"
            )));
        }
        // not the random id of an upload: the same part may still be uploaded after a failure
        let mut random = [0; 8];
        random.copy_from_slice(&id.as_bytes()[8..]);
        let forwarded = tokio::time::timeout(
            self.inner.cfg.call_timeout,
            self.inner
                .t
                .forward_document(from, message, to, i64::from_le_bytes(random)),
        )
        .await
        .map_err(|_| transient("forwarding a part took too long".to_owned()))?
        .map_err(|error| transient(error.to_string()))?;
        Ok(forwarded.map(|message| encode_ref(to, message)))
    }

    async fn resolve_part_upload(&self, id: UploadId) -> Result<Option<RemoteRef>, StorageError> {
        self.check_held()?;
        match self.search_part(id).await? {
            PartSearch::Found(remote) => Ok(Some(remote)),
            PartSearch::Absent(marker) => Err(transient(format!(
                "upload marker {marker} is not searchable yet"
            ))),
            PartSearch::Unknown(e) => Err(e),
        }
    }

    async fn settle_part_upload(&self, id: UploadId) -> Result<Option<RemoteRef>, StorageError> {
        self.check_held()?;
        // A search can lag behind a publication, so an absence is searched for again over the same
        // growing waits as a duplicate publication (find_published) before it counts as absence.
        for lookup in 0..MARKER_LOOKUPS {
            match self.search_part(id).await? {
                PartSearch::Found(remote) => return Ok(Some(remote)),
                PartSearch::Unknown(e) => return Err(e),
                PartSearch::Absent(_) if lookup + 1 == MARKER_LOOKUPS => return Ok(None),
                PartSearch::Absent(_) => {
                    let wait = self.inner.cfg.backoff_base * 2u32.pow(lookup + 1);
                    self.inner
                        .sleep(wait.min(self.inner.cfg.backoff_max), true)
                        .await?;
                }
            }
        }
        Ok(None)
    }

    async fn get_range(
        &self,
        r: &RemoteRef,
        offset: u64,
        len: u64,
    ) -> Result<Vec<u8>, StorageError> {
        self.check_held()?;
        if let Some((channel, message)) = decode_ref(r) {
            if !self.allows(channel) {
                return Err(permanent("the reference points to an unconfigured channel"));
            }
            return self
                .read_range_from(MessageSource::Channel(channel), message, offset, len)
                .await;
        }
        if let Some((dialog, message)) = decode_dialog_ref(r) {
            if !self.allows_dialog(dialog) {
                return Err(permanent("the reference points to an unconfigured dialog"));
            }
            return self
                .read_range_from(MessageSource::Dialog(dialog), message, offset, len)
                .await;
        }
        Err(permanent("malformed remote reference"))
    }

    async fn check_part(&self, r: &RemoteRef) -> Result<(), StorageError> {
        self.check_held()?;
        // the message is read again: a cached document outlives a deleted message
        let source = if let Some((channel, message)) = decode_ref(r)
            && self.allows(channel)
        {
            (MessageSource::Channel(channel), message)
        } else if let Some((dialog, message)) = decode_dialog_ref(r)
            && self.allows_dialog(dialog)
        {
            (MessageSource::Dialog(dialog), message)
        } else {
            return Err(permanent("the reference cannot be checked"));
        };
        self.inner.refresh_from(source.0, source.1).await?;
        Ok(())
    }

    async fn check_parts(&self, refs: &[RemoteRef]) -> Vec<Result<(), StorageError>> {
        let mut answers: Vec<Result<(), StorageError>> = refs.iter().map(|_| Ok(())).collect();
        // (position in `refs`, message) of the parts that can be asked for together
        let mut by_channel: Vec<(ChannelRef, Vec<(usize, i32)>)> = Vec::new();
        for (at, r) in refs.iter().enumerate() {
            match decode_ref(r) {
                Some((channel, message)) if self.allows(channel) && self.check_held().is_ok() => {
                    match by_channel.iter_mut().find(|(c, _)| *c == channel) {
                        Some((_, list)) => list.push((at, message)),
                        None => by_channel.push((channel, vec![(at, message)])),
                    }
                }
                _ => answers[at] = self.check_part(r).await,
            }
        }
        for (channel, list) in by_channel {
            for chunk in list.chunks(100) {
                let ids: Vec<i32> = chunk.iter().map(|&(_, message)| message).collect();
                let (transport, wanted) = (&self.inner.t, ids.as_slice());
                let found = self
                    .inner
                    .call("get_messages", move || {
                        transport.get_messages(channel, wanted)
                    })
                    .await;
                for &(at, id) in chunk {
                    answers[at] = match &found {
                        Err(e) => Err(e.clone()),
                        Ok(found) => match found
                            .iter()
                            .find(|m| m.id == id)
                            .and_then(|m| m.doc.clone())
                        {
                            Some(doc) => {
                                let source = MessageSource::Channel(channel);
                                self.inner.remember_from(source, id, doc);
                                Ok(())
                            }
                            None => Err(permanent(format!(
                                "message {id} is gone or has no document"
                            ))),
                        },
                    };
                }
            }
        }
        answers
    }

    async fn delete(&self, r: &RemoteRef) -> Result<(), StorageError> {
        self.check_held()?;
        self.check_newer()?;
        let (channel, message) = self.own_message(r)?;
        if channel != self.inner.channel {
            return Ok(());
        }
        self.delete_message_from(channel, message).await
    }
}

mod newer;

#[cfg(test)]
mod tests;
