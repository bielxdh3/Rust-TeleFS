//! In-memory Telegram for tests: scripted auth, a message/file store that enforces the
//! documented upload/download rules, fault injection and request recording.

use crate::error::TgError;
use crate::ranges::{self, PART_SIZE};
use crate::transport::*;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;

#[derive(Default)]
struct Stored {
    text: String,
    doc: Option<(i64, Vec<u8>)>, // doc id, bytes
}

/// The "reached" signal of held chunks and the receiver that lets them go.
type Hold = (Arc<Notify>, tokio::sync::watch::Receiver<bool>);

#[derive(Default)]
struct Inner {
    // scripts: the next call pops from here, otherwise default behaviour
    export: VecDeque<TgResult<LoginToken>>,
    import: VecDeque<TgResult<LoginToken>>,
    code: VecDeque<TgResult<()>>,
    code_info: Option<CodeInfo>,
    sign_in: VecDeque<TgResult<SignIn>>,
    password: VecDeque<TgResult<()>>,
    authorized: bool,
    premium: bool,
    logged_out: bool,
    export_counter: u32,
    expiry_secs: i64,
    now: i64,

    channels: Vec<ChannelInfo>,
    dialogs: Vec<DialogInfo>,
    next_id: i64,
    parts: HashMap<i64, BTreeMap<u32, Vec<u8>>>,
    messages: BTreeMap<(i64, i32), Stored>,
    document_names: HashMap<(i64, i32), String>,
    document_mime_types: HashMap<(i64, i32), String>,
    /// Unix seconds; a document without one counts as just sent.
    document_dates: HashMap<(i64, i32), i64>,
    published_by_random_id: HashMap<(i64, i64), i32>,
    next_msg: i32,
    pinned: HashMap<i64, Vec<i32>>,
    doc_dc: HashMap<i64, i32>,
    /// document id -> current valid file reference
    refs: HashMap<i64, Vec<u8>>,
    ref_counter: u32,

    faults: HashMap<&'static str, VecDeque<TgError>>,
    calls: HashMap<&'static str, u64>,
    file_requests: Vec<(u64, u32, Option<i32>)>,
    file_output_ranges: Vec<(usize, usize)>,
    latency: std::time::Duration,
    /// Chunk uploads started so far, counted from 1 in the order they began.
    upload_part_calls: u64,
    /// Attempts observed for each file part, used to count retransmissions in tests.
    upload_attempts_by_part: HashMap<(i64, u32), u64>,
    /// `(n, pause)`: the `n`th chunk upload hangs for `pause` before it reaches a connection,
    /// the way a request the server never answers does.
    stalled_upload_calls: Vec<(u64, std::time::Duration)>,
    /// One upload part index to pause, with a signal for tests to observe and release it.
    paused_upload_parts: HashMap<u32, (Arc<Notify>, Arc<Notify>)>,
    /// The chunk content to hold.
    held_upload: Option<(&'static [u8], Hold)>,
    /// Connections that carry file chunks (chunk `n` goes through `n % lanes`) and how many
    /// bytes per second each can send; a connection sends one chunk at a time.
    lanes: Vec<Arc<tokio::sync::Mutex<()>>>,
    lane_bytes_per_sec: u64,
    /// Optional total link cap shared by every connection, for realistic bandwidth models.
    shared_link_bytes_per_sec: Option<u64>,
    lane_upload_attempts: [u64; crate::lanes::MAX_UPLOAD_CONNECTIONS],
    slow_connections: HashMap<usize, (std::time::Instant, u32)>,
    upload_rtts: VecDeque<std::time::Duration>,
    /// Bytes of file chunks accepted so far.
    saved_bytes: u64,
    fixed_upload_connections: bool,
    /// Fake network connections above this concurrent lane count reset and reconnect slowly.
    connection_reset_threshold: Option<usize>,
    connection_reconnect_delay: std::time::Duration,
    lane_reconnect_until: HashMap<usize, std::time::Instant>,
    /// Lanes that reset in the current reset burst, so each lane resets once per burst. A burst
    /// ends when the pool is back at the threshold; growth above the threshold starts a new one.
    lanes_reset: HashSet<usize>,
    connection_resets: u64,
    send_document_response_delay: std::time::Duration,
    lose_next_send_document_response: bool,
    hang_next_send_document_response: bool,
    hang_next_call: Option<&'static str>,
    duplicate_reused_random_ids: bool,
    hidden_marker_searches: u32,
    inflight: HashMap<&'static str, u64>,
    max_inflight: HashMap<&'static str, u64>,
    create_channel_pause: Option<(Arc<Notify>, Arc<Notify>)>,
    paused_calls: HashMap<&'static str, (Arc<Notify>, Arc<Notify>)>,
    gates: HashMap<&'static str, Arc<tokio::sync::watch::Sender<bool>>>,
    /// `(channel, message)` -> the data center its document moves to on the next lookup.
    dc_on_lookup: HashMap<(i64, i32), i32>,
    /// When set, data centers other than the account's home one answer AUTH_KEY_UNREGISTERED
    /// until our authorization has been imported there.
    dc_authorization_required: bool,
    imported_dcs: Vec<i32>,
}

enum FakeUploadResult {
    Saved(bool),
    PoolChanged { old: usize, new: usize },
}

struct RateLimit {
    per_sec: f64,
    burst: f64,
    tokens: f64,
    at: std::time::Instant,
    wait_secs: u32,
}

struct FakeUploadChunk {
    lane: usize,
    file_id: i64,
    part: u32,
    total_parts: u32,
    bytes: Arc<Vec<u8>>,
    started: std::time::Instant,
    stall: Option<std::time::Duration>,
    pause: Option<(Arc<Notify>, Arc<Notify>)>,
}

/// The data center the fake account lives on.
const ACCOUNT_HOME_DC: i32 = 2;

pub struct FakeTransport {
    inner: Mutex<Inner>,
    upload_control: crate::lanes::UploadController,
    lane_board: crate::lanes::LaneBoard,
    lane_progress: Vec<crate::lanes::Progress>,
    upload_slots: Arc<tokio::sync::Semaphore>,
    shared_link: Arc<tokio::sync::Mutex<()>>,
    resent_upload_copies: AtomicU64,
    update: Notify,
    upload_chunks_in_flight: AtomicU64,
    max_upload_chunks_in_flight: AtomicU64,
    main_stalls: AtomicU64,
    chunk_permit_wait_ns: AtomicU64,
    chunk_permit_wait_count: AtomicU64,
    chunk_permit_wait_max_ns: AtomicU64,
    flood_waits: AtomicU64,
    noted_wait: Mutex<Option<std::time::Instant>>,
    rate_limit: Mutex<Option<RateLimit>>,
}

/// Counts one call of `op` as in flight until it is dropped.
struct InFlight<'a> {
    fake: &'a FakeTransport,
    op: &'static str,
}

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        if let Some(n) = self.fake.g().inflight.get_mut(self.op) {
            *n -= 1;
        }
    }
}

struct UploadChunkGuard<'a>(&'a FakeTransport);

impl Drop for UploadChunkGuard<'_> {
    fn drop(&mut self) {
        self.0
            .upload_chunks_in_flight
            .fetch_sub(1, Ordering::SeqCst);
    }
}

impl Default for FakeTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeTransport {
    pub fn new() -> Self {
        let inner = Inner {
            expiry_secs: 30,
            now: 1_000_000,
            next_id: 1000,
            next_msg: 1,
            ..Inner::default()
        };
        Self {
            inner: Mutex::new(inner),
            upload_control: crate::lanes::UploadController::default(),
            lane_board: crate::lanes::LaneBoard::new(crate::lanes::MAX_UPLOAD_CONNECTIONS - 1),
            lane_progress: (0..crate::lanes::MAX_UPLOAD_CONNECTIONS)
                .map(|_| crate::lanes::Progress::default())
                .collect(),
            upload_slots: Arc::new(tokio::sync::Semaphore::new(
                crate::lanes::MAX_UPLOAD_CHUNKS_IN_FLIGHT,
            )),
            shared_link: Arc::new(tokio::sync::Mutex::new(())),
            resent_upload_copies: AtomicU64::new(0),
            update: Notify::new(),
            upload_chunks_in_flight: AtomicU64::new(0),
            max_upload_chunks_in_flight: AtomicU64::new(0),
            main_stalls: AtomicU64::new(0),
            chunk_permit_wait_ns: AtomicU64::new(0),
            chunk_permit_wait_count: AtomicU64::new(0),
            chunk_permit_wait_max_ns: AtomicU64::new(0),
            flood_waits: AtomicU64::new(0),
            noted_wait: Mutex::default(),
            rate_limit: Mutex::default(),
        }
    }

    fn g(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    // ----- scripting -----
    pub fn push_export(&self, r: TgResult<LoginToken>) {
        self.g().export.push_back(r);
    }
    pub fn push_import(&self, r: TgResult<LoginToken>) {
        self.g().import.push_back(r);
    }
    pub fn push_code(&self, r: TgResult<()>) {
        self.g().code.push_back(r);
    }
    /// How the next requested code was sent.
    pub fn set_code_info(&self, info: CodeInfo) {
        self.g().code_info = Some(info);
    }
    pub fn push_sign_in(&self, r: TgResult<SignIn>) {
        self.g().sign_in.push_back(r);
    }
    pub fn push_password(&self, r: TgResult<()>) {
        self.g().password.push_back(r);
    }
    /// Pretend `updateLoginToken` arrived.
    pub fn trigger_login_update(&self) {
        self.update.notify_one();
    }
    pub fn set_now(&self, now: i64) {
        self.g().now = now;
    }
    pub fn now(&self) -> i64 {
        self.g().now
    }
    pub fn set_premium(&self, p: bool) {
        self.g().premium = p;
    }
    pub fn set_authorized(&self, a: bool) {
        self.g().authorized = a;
    }
    pub fn is_authorized_for_test(&self) -> bool {
        self.g().authorized
    }
    pub fn was_logged_out(&self) -> bool {
        self.g().logged_out
    }
    /// Pause the next `create_channel` right after the channel exists (and is discoverable),
    /// before it returns. Returns `(reached, release)`: wait on `reached`, then `notify_one`
    /// on `release` to let the call finish.
    pub fn pause_next_create_channel(&self) -> (Arc<Notify>, Arc<Notify>) {
        let gates = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        self.g().create_channel_pause = Some(gates.clone());
        gates
    }

    /// Hold the next call of op until the test releases it, without a timer.
    pub fn pause_next_call(&self, op: &'static str) -> (Arc<Notify>, Arc<Notify>) {
        let gates = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        self.g().paused_calls.insert(op, gates.clone());
        gates
    }

    /// Make every call of `op` wait, still counted as in flight, until [`open_gate`] is called.
    /// Tests use it to hold an operation open without racing a timer.
    ///
    /// [`open_gate`]: FakeTransport::open_gate
    pub fn close_gate(&self, op: &'static str) {
        let mut g = self.g();
        let gate = g
            .gates
            .entry(op)
            .or_insert_with(|| Arc::new(tokio::sync::watch::channel(true).0));
        gate.send_replace(false);
    }

    /// Release every call held by [`close_gate`](FakeTransport::close_gate).
    pub fn open_gate(&self, op: &'static str) {
        if let Some(gate) = self.g().gates.get(op) {
            gate.send_replace(true);
        }
    }

    pub fn set_latency(&self, d: std::time::Duration) {
        self.g().latency = d;
    }

    /// Make the `nth` chunk upload (counting from 1) hang for `pause` before it is sent, like a
    /// request whose answer never comes.
    pub fn stall_upload_call(&self, nth: u64, pause: std::time::Duration) {
        self.g().stalled_upload_calls.push((nth, pause));
    }

    /// Hold the first chunk with this part index until the test releases it.
    pub fn pause_upload_part(&self, part: u32) -> (Arc<Notify>, Arc<Notify>) {
        let gates = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        self.g().paused_upload_parts.insert(part, gates.clone());
        gates
    }

    /// Hold every send of a chunk made of exactly `content`, repeats after a stall included, until
    /// `true` is sent. Other uploads go on, so none of them can take the hold meant for this one.
    pub fn hold_upload_of(
        &self,
        content: &'static [u8],
    ) -> (Arc<Notify>, tokio::sync::watch::Sender<bool>) {
        let reached = Arc::new(Notify::new());
        let (release, released) = tokio::sync::watch::channel(false);
        self.g().held_upload = Some((content, (reached.clone(), released)));
        (reached, release)
    }

    /// Model Telegram's per-connection cap: `connections` lanes, each sending one chunk at a time
    /// at `bytes_per_sec`.
    pub fn set_connection_cap(&self, connections: usize, bytes_per_sec: u64) {
        let mut g = self.g();
        g.lanes = (0..connections.max(1))
            .map(|_| Arc::new(tokio::sync::Mutex::new(())))
            .collect();
        g.lane_bytes_per_sec = bytes_per_sec;
        g.shared_link_bytes_per_sec = None;
    }

    /// Model one bandwidth cap shared by every upload connection.
    /// Answer FLOOD_PREMIUM_WAIT once chunks arrive faster than `per_sec` for longer than
    /// `burst` bytes allow, as Telegram does.
    pub fn set_upload_rate_limit(&self, per_sec: u64, burst: u64, wait_secs: u32) {
        *self.rate_limit.lock().unwrap() = Some(RateLimit {
            per_sec: per_sec as f64,
            burst: burst as f64,
            tokens: burst as f64,
            at: crate::lanes::now(),
            wait_secs,
        });
    }

    fn check_rate(&self, bytes: usize) -> TgResult<()> {
        let mut limit = self.rate_limit.lock().unwrap();
        let Some(limit) = limit.as_mut() else {
            return Ok(());
        };
        let now = crate::lanes::now();
        let refill = now.saturating_duration_since(limit.at).as_secs_f64() * limit.per_sec;
        limit.tokens = (limit.tokens + refill).min(limit.burst);
        limit.at = now;
        if limit.tokens < bytes as f64 {
            let wait = Some(limit.wait_secs);
            return Err(TgError::rpc(420, "FLOOD_PREMIUM_WAIT", wait));
        }
        limit.tokens -= bytes as f64;
        Ok(())
    }

    pub fn set_shared_upload_cap(&self, total_bytes_per_sec: u64) {
        self.g().shared_link_bytes_per_sec = Some(total_bytes_per_sec.max(1));
    }

    /// Pin the active pool size in throughput tests that compare fixed lane counts.
    pub fn set_upload_connections(&self, connections: usize) {
        self.upload_control.set_connections(connections);
        self.lane_board.set_connections(connections);
        self.g().fixed_upload_connections = true;
    }

    /// Pin only the request window in throughput tests, leaving the selected connection count fixed.
    pub fn set_upload_window_limit(&self, chunks: usize) {
        self.upload_control.set_window_limit(chunks);
    }

    /// Slow one fake upload connection by a bounded factor for stress measurements.
    pub fn slow_connection(&self, lane: usize, factor: u32, duration: std::time::Duration) {
        self.g()
            .slow_connections
            .insert(lane, (crate::lanes::now() + duration, factor.max(1)));
    }

    /// Reset every request assigned above `threshold` concurrent connections, and keep each
    /// reset lane unavailable for `reconnect_delay`.
    pub fn set_connection_reset_threshold(
        &self,
        threshold: usize,
        reconnect_delay: std::time::Duration,
    ) {
        let mut g = self.g();
        g.connection_reset_threshold = Some(threshold);
        g.connection_reconnect_delay = reconnect_delay;
        g.lane_reconnect_until.clear();
        g.lanes_reset.clear();
        g.connection_resets = 0;
    }

    pub fn current_upload_connections(&self) -> usize {
        self.upload_control.connections()
    }

    pub fn lowest_upload_connections(&self) -> usize {
        self.upload_control.lowest_connections()
    }

    pub fn connection_resets(&self) -> u64 {
        self.g().connection_resets
    }

    pub fn set_send_document_response_delay(&self, delay: std::time::Duration) {
        self.g().send_document_response_delay = delay;
    }

    pub fn lose_next_send_document_response(&self) {
        self.g().lose_next_send_document_response = true;
    }

    /// Model a publication that is accepted but whose answer never comes: the next
    /// `send_document` records the message, then never returns.
    pub fn never_answer_next_send_document(&self) {
        self.g().hang_next_send_document_response = true;
    }

    /// The next call of `op` never returns.
    pub fn never_answer_next_call(&self, op: &'static str) {
        self.g().hang_next_call = Some(op);
    }

    /// Main-connection stalls the transport was told about.
    pub fn main_stalls(&self) -> u64 {
        self.main_stalls.load(Ordering::SeqCst)
    }

    /// Model Telegram's documented response after a request was accepted but its response was
    /// lost: retrying the same random_id returns RANDOM_ID_DUPLICATE.
    pub fn duplicate_reused_random_ids(&self) {
        self.g().duplicate_reused_random_ids = true;
    }

    /// Simulate delayed message search indexing for the next `count` lookups.
    pub fn hide_next_marker_searches(&self, count: u32) {
        self.g().hidden_marker_searches = count;
    }

    /// The next `n` calls to `op` fail with `err`. Ops: `save_file_part`, `send_document`,
    /// `send_text`, `get_message`, `delete_messages`, `get_file`, `create_channel`, ...
    pub fn fail_next(&self, op: &'static str, n: usize, err: TgError) {
        let mut g = self.g();
        let q = g.faults.entry(op).or_default();
        for _ in 0..n {
            q.push_back(err.clone());
        }
    }

    /// Most simultaneous calls of `op` seen (meaningful with a latency set).
    pub fn max_in_flight(&self, op: &'static str) -> u64 {
        self.g().max_inflight.get(op).copied().unwrap_or(0)
    }

    pub fn calls(&self, op: &'static str) -> u64 {
        self.g().calls.get(op).copied().unwrap_or(0)
    }

    /// Bytes of file chunks the fake accepted so far (a chunk counts once it was sent).
    pub fn saved_bytes(&self) -> u64 {
        self.g().saved_bytes
    }

    pub fn in_flight(&self, op: &'static str) -> u64 {
        self.g().inflight.get(op).copied().unwrap_or(0)
    }

    /// Chunk RPCs that have started and have not finished sending on their fake connection.
    pub fn upload_chunks_in_flight(&self) -> u64 {
        self.upload_chunks_in_flight.load(Ordering::SeqCst)
    }

    /// Peak simultaneous chunk RPCs, including time queued for a connection's bandwidth slot.
    pub fn max_upload_chunks_in_flight(&self) -> u64 {
        self.max_upload_chunks_in_flight.load(Ordering::SeqCst)
    }

    /// Fake per-connection upload attempts, including failed sends and retries.
    pub fn lane_upload_attempts(&self) -> [u64; crate::lanes::MAX_UPLOAD_CONNECTIONS] {
        self.g().lane_upload_attempts
    }

    pub fn resent_upload_copies(&self) -> u64 {
        self.resent_upload_copies.load(Ordering::Relaxed)
    }

    /// `(offset, limit, dc)` of every `get_file`.
    pub fn file_requests(&self) -> Vec<(u64, u32, Option<i32>)> {
        self.g().file_requests.clone()
    }

    /// `(address, length)` of each output slice passed to `get_file_into`.
    pub fn file_output_ranges(&self) -> Vec<(usize, usize)> {
        self.g().file_output_ranges.clone()
    }

    /// Make every file reference handed out so far stale (FILE_REFERENCE_EXPIRED).
    pub fn expire_file_references(&self) {
        let mut g = self.g();
        g.ref_counter += 1;
        let c = g.ref_counter;
        for v in g.refs.values_mut() {
            *v = format!("ref-{c}").into_bytes();
        }
    }

    /// Serve this document from `dc`; requests to other data centers get FILE_MIGRATE.
    pub fn set_document_dc(&self, doc_id: i64, dc: i32) {
        self.g().doc_dc.insert(doc_id, dc);
    }

    /// Serve the document of message `id` from `dc` (other data centers get FILE_MIGRATE).
    pub fn set_message_dc(&self, channel: i64, id: i32, dc: i32) {
        let mut g = self.g();
        if let Some(doc_id) = g
            .messages
            .get(&(channel, id))
            .and_then(|m| m.doc.as_ref())
            .map(|d| d.0)
        {
            g.doc_dc.insert(doc_id, dc);
        }
    }

    /// Other data centers refuse the account until its authorization is imported there.
    pub fn require_dc_authorization(&self) {
        self.g().dc_authorization_required = true;
    }

    /// The document of message `id` moves to `dc` when it is next looked up (a refetch).
    pub fn move_message_on_next_lookup(&self, channel: i64, id: i32, dc: i32) {
        self.g().dc_on_lookup.insert((channel, id), dc);
    }

    pub fn corrupt_document(&self, doc_id: i64, at: usize) {
        for m in self.g().messages.values_mut() {
            if let Some((id, bytes)) = &mut m.doc
                && *id == doc_id
                && let Some(b) = bytes.get_mut(at)
            {
                *b ^= 0xff;
            }
        }
    }

    /// Cut the document down to its first `len` bytes (a damaged or partial upload).
    pub fn truncate_document(&self, doc_id: i64, len: usize) {
        for m in self.g().messages.values_mut() {
            if let Some((id, bytes)) = &mut m.doc
                && *id == doc_id
            {
                bytes.truncate(len);
            }
        }
    }

    pub fn message_ids(&self, channel: i64) -> Vec<i32> {
        self.g()
            .messages
            .keys()
            .filter(|(c, _)| *c == channel)
            .map(|(_, m)| *m)
            .collect()
    }

    pub fn message_text(&self, channel: i64, id: i32) -> Option<String> {
        self.g()
            .messages
            .get(&(channel, id))
            .map(|m| m.text.clone())
    }

    pub fn unpin_for_test(&self, channel: i64, id: i32) {
        if let Some(pinned) = self.g().pinned.get_mut(&channel) {
            pinned.retain(|message_id| *message_id != id);
        }
    }

    pub fn document_bytes(&self, channel: i64, id: i32) -> Option<Vec<u8>> {
        self.g()
            .messages
            .get(&(channel, id))
            .and_then(|m| m.doc.as_ref().map(|d| d.1.clone()))
    }

    /// Add a channel as if the user had created it earlier (for discovery tests).
    pub fn seed_channel(&self, title: &str, about: &str) -> ChannelInfo {
        let mut g = self.g();
        g.next_id += 1;
        let info = ChannelInfo {
            channel: ChannelRef {
                id: g.next_id,
                access_hash: g.next_id * 7,
            },
            title: title.into(),
            about: about.into(),
        };
        g.channels.push(info.clone());
        g.dialogs.push(DialogInfo {
            id: info.channel.id,
            title: info.title.clone(),
            kind: DialogKind::Channel,
            channel: Some(info.channel),
        });
        info
    }

    pub fn seed_group(&self, title: &str) -> DialogInfo {
        let mut g = self.g();
        g.next_id += 1;
        let info = DialogInfo {
            id: g.next_id,
            title: title.into(),
            kind: DialogKind::Group,
            channel: None,
        };
        g.dialogs.push(info.clone());
        info
    }

    pub fn about_of(&self, channel: i64) -> Option<String> {
        self.g()
            .channels
            .iter()
            .find(|c| c.channel.id == channel)
            .map(|c| c.about.clone())
    }

    /// Seed a remote document for a dialog without counting it as an API mutation.
    pub fn seed_document(&self, chat: i64, name: &str, bytes: Vec<u8>) -> (i32, u64) {
        let mut g = self.g();
        g.next_id += 1;
        let doc = g.next_id;
        let message = g.next_msg;
        g.next_msg += 1;
        let size = bytes.len() as u64;
        g.messages.insert(
            (chat, message),
            Stored {
                text: String::new(),
                doc: Some((doc, bytes)),
            },
        );
        g.document_names.insert((chat, message), name.to_owned());
        (message, size)
    }

    pub fn seed_document_with_mime(
        &self,
        chat: i64,
        name: &str,
        mime_type: &str,
        bytes: Vec<u8>,
    ) -> (i32, u64) {
        let result = self.seed_document(chat, name, bytes);
        self.g()
            .document_mime_types
            .insert((chat, result.0), mime_type.to_owned());
        result
    }

    /// When a seeded document was sent.
    pub fn set_document_date(&self, chat: i64, message: i32, unix_secs: i64) {
        self.g().document_dates.insert((chat, message), unix_secs);
    }

    /// A document with a chosen caption, as another publisher or an edited copy would leave it.
    pub fn seed_captioned_document(&self, chat: i64, caption: &str, bytes: Vec<u8>) -> i32 {
        let mut g = self.g();
        g.next_id += 1;
        let doc = g.next_id;
        let message = g.next_msg;
        g.next_msg += 1;
        g.messages.insert(
            (chat, message),
            Stored {
                text: caption.into(),
                doc: Some((doc, bytes)),
            },
        );
        g.document_names
            .insert((chat, message), "copy.bin".to_owned());
        message
    }

    /// Count the call, apply latency, and pop an injected fault.
    async fn enter(&self, op: &'static str) -> TgResult<()> {
        let hang = {
            let mut g = self.g();
            if g.hang_next_call == Some(op) {
                g.hang_next_call = None;
                true
            } else {
                false
            }
        };
        if hang {
            std::future::pending::<()>().await;
        }
        let (latency, fault, gate, pause) = {
            let mut g = self.g();
            *g.calls.entry(op).or_default() += 1;
            let now = {
                let n = g.inflight.entry(op).or_default();
                *n += 1;
                *n
            };
            let m = g.max_inflight.entry(op).or_default();
            *m = (*m).max(now);
            let fault = g.faults.get_mut(op).and_then(VecDeque::pop_front);
            let gate = g.gates.get(op).map(|gate| gate.subscribe());
            let pause = g.paused_calls.remove(op);
            (g.latency, fault, gate, pause)
        };
        // released however the call ends, including when it is dropped while it waits
        let _in_flight = InFlight { fake: self, op };
        if let Some((reached, release)) = pause {
            reached.notify_one();
            release.notified().await;
        }
        if let Some(mut gate) = gate {
            let _ = gate.wait_for(|open| *open).await;
        }
        if !latency.is_zero() {
            tokio::time::sleep(latency).await;
        }
        fault.map_or(Ok(()), Err)
    }

    fn doc_for(g: &mut Inner, channel: i64, id: i32) -> Option<Message> {
        let m = g.messages.get(&(channel, id))?;
        let text = m.text.clone();
        let doc = m
            .doc
            .as_ref()
            .map(|(doc_id, bytes)| (*doc_id, bytes.len() as u64));
        let doc = doc.map(|(doc_id, size)| {
            let reference = g
                .refs
                .entry(doc_id)
                .or_insert_with(|| format!("ref-{}", g.ref_counter).into_bytes())
                .clone();
            DocRef {
                photo_size: None,
                id: doc_id,
                access_hash: doc_id * 3,
                file_reference: reference,
                dc: g.doc_dc.get(&doc_id).copied().unwrap_or(2),
                size,
            }
        });
        Some(Message { id, text, doc })
    }

    async fn save_file_part_on_lane(&self, upload: FakeUploadChunk) -> TgResult<FakeUploadResult> {
        let FakeUploadChunk {
            lane,
            file_id,
            part,
            total_parts,
            bytes,
            started,
            stall,
            pause,
        } = upload;
        {
            let mut g = self.g();
            if let Some(attempts) = g.lane_upload_attempts.get_mut(lane) {
                *attempts += 1;
            }
            let attempts = g
                .upload_attempts_by_part
                .entry((file_id, part))
                .or_default();
            if *attempts > 0 {
                self.resent_upload_copies.fetch_add(1, Ordering::Relaxed);
            }
            *attempts += 1;
        }
        if let Some((reached, release)) = pause {
            reached.notify_one();
            release.notified().await;
        }
        if let Some(pause) = stall {
            tokio::time::sleep(pause).await;
        }
        self.enter("save_file_part").await?;
        if bytes.is_empty() {
            return Err(rpc(400, "FILE_PART_EMPTY"));
        }
        if bytes.len() as u64 > PART_SIZE {
            return Err(rpc(400, "FILE_PART_TOO_BIG"));
        }
        if part >= total_parts || u64::from(total_parts) > ranges::MAX_PARTS_PREMIUM {
            return Err(rpc(400, "FILE_PART_INVALID"));
        }

        let now = crate::lanes::now();
        let (cap, reset) = {
            let mut g = self.g();
            let reconnecting = g
                .lane_reconnect_until
                .get(&lane)
                .is_some_and(|until| *until > now);
            let threshold = g.connection_reset_threshold;
            let reconnect_delay = g.connection_reconnect_delay;
            let connections = self.upload_control.connections().max(1);
            if threshold.is_some_and(|limit| connections <= limit) {
                g.lanes_reset.clear();
            }
            let above_threshold =
                threshold.is_some_and(|limit| connections > limit && lane >= limit);
            let already_reset = g.lanes_reset.contains(&lane);
            let reset = if reconnecting || (above_threshold && !already_reset) {
                g.connection_resets += 1;
                g.lanes_reset.insert(lane);
                let until = if reconnecting {
                    g.lane_reconnect_until.get(&lane).copied().unwrap_or(now)
                } else {
                    let until = now + reconnect_delay;
                    g.lane_reconnect_until.insert(lane, until);
                    until
                };
                threshold.map(|limit| (lane, limit, until))
            } else {
                None
            };
            let physical_connections = g.lanes.len().min(connections);
            let cap = if let Some(rate) = g.shared_link_bytes_per_sec {
                Some((self.shared_link.clone(), rate))
            } else {
                (physical_connections > 0).then(|| {
                    let factor = g
                        .slow_connections
                        .get(&lane)
                        .filter(|(until, _)| *until > now)
                        .map(|(_, factor)| *factor)
                        .unwrap_or(1);
                    (
                        g.lanes[lane % physical_connections].clone(),
                        g.lane_bytes_per_sec / u64::from(factor),
                    )
                })
            };
            (cap, reset)
        };
        if let Some((lane, threshold, until)) = reset {
            self.lane_board.park(lane, until);
            if let Some((old, new)) = self.upload_control.failed() {
                self.lane_board.set_connections(new);
                return Ok(FakeUploadResult::PoolChanged { old, new });
            }
            return Err(TgError::Io(format!(
                "connection {lane} reset above {threshold} concurrent connections"
            )));
        }
        if let Some((lane_lock, rate)) = cap {
            let _sending = lane_lock.lock().await;
            tokio::time::sleep(std::time::Duration::from_secs_f64(
                bytes.len() as f64 / rate.max(1) as f64,
            ))
            .await;
        }

        self.check_rate(bytes.len())?;

        let mut g = self.g();
        let already_saved = g
            .parts
            .get(&file_id)
            .and_then(|parts| parts.get(&part))
            .is_some();
        if let Some(previous) = g.parts.get(&file_id).and_then(|parts| parts.get(&part))
            && previous != bytes.as_ref()
        {
            return Err(rpc(400, "FILE_PART_CONFLICT"));
        }
        if !already_saved {
            g.saved_bytes += bytes.len() as u64;
        }
        g.parts
            .entry(file_id)
            .or_default()
            .insert(part, bytes.as_ref().clone());
        if g.upload_rtts.len() == 256 {
            g.upload_rtts.pop_front();
        }
        g.upload_rtts
            .push_back(crate::lanes::now().saturating_duration_since(started));
        Ok(FakeUploadResult::Saved(!already_saved))
    }
}

fn rpc(code: i32, name: &str) -> TgError {
    TgError::rpc(code, name, None)
}

impl Transport for FakeTransport {
    fn session_bytes(&self) -> Option<Vec<u8>> {
        Some(b"fake-session-bytes".to_vec())
    }

    fn upload_slots(&self) -> Arc<tokio::sync::Semaphore> {
        self.upload_slots.clone()
    }

    fn adaptive_upload_window(&self) -> Arc<crate::lanes::UploadWindow> {
        self.upload_control.window()
    }

    fn flood_wait_remaining(&self) -> std::time::Duration {
        self.upload_stats().flood_wait_remaining
    }

    fn note_flood_wait(&self, wait: std::time::Duration) {
        let now = crate::lanes::now();
        let mut noted = self.noted_wait.lock().unwrap();
        if noted.is_none_or(|until| until <= now) {
            self.flood_waits.fetch_add(1, Ordering::Relaxed);
        }
        *noted = (*noted).max(Some(now + wait));
    }

    fn upload_stats(&self) -> UploadTransportStats {
        let total_connections = self.upload_control.connections().max(1);
        let (confirmed_bytes, mut round_trips) = {
            let mut g = self.g();
            (
                g.saved_bytes,
                std::mem::take(&mut g.upload_rtts)
                    .into_iter()
                    .collect::<Vec<_>>(),
            )
        };
        let mut per_connection_chunks_in_flight = [0; crate::lanes::MAX_UPLOAD_CONNECTIONS];
        for (slot, lane) in per_connection_chunks_in_flight
            .iter_mut()
            .zip(self.lane_progress.iter().take(total_connections))
        {
            *slot = lane.in_flight();
        }
        let chunks_in_flight = per_connection_chunks_in_flight[..total_connections]
            .iter()
            .sum();
        let (median_chunk_rtt, p95_chunk_rtt) =
            crate::lanes::percentiles(&mut round_trips).unwrap_or_default();
        UploadTransportStats {
            confirmed_bytes,
            chunks_in_flight,
            busy_connections: per_connection_chunks_in_flight
                .iter()
                .take(total_connections)
                .filter(|count| **count > 0)
                .count(),
            total_connections,
            median_chunk_rtt,
            p95_chunk_rtt,
            flood_wait_remaining: self
                .noted_wait
                .lock()
                .unwrap()
                .map_or(std::time::Duration::ZERO, |until| {
                    until.saturating_duration_since(crate::lanes::now())
                })
                .max(
                    self.lane_board
                        .pause_left(crate::lanes::now())
                        .unwrap_or_default(),
                ),
            chunk_permit_wait_total: std::time::Duration::from_nanos(
                self.chunk_permit_wait_ns.load(Ordering::Relaxed),
            ),
            chunk_permit_wait_count: self.chunk_permit_wait_count.load(Ordering::Relaxed),
            chunk_permit_wait_max: std::time::Duration::from_nanos(
                self.chunk_permit_wait_max_ns.swap(0, Ordering::Relaxed),
            ),
            per_connection_chunks_in_flight,
            resent_copies: self.resent_upload_copies.load(Ordering::Relaxed),
            flood_waits: self.flood_waits.load(Ordering::Relaxed),
        }
    }

    fn record_chunk_permit_wait(&self, wait: std::time::Duration) {
        let nanos = wait.as_nanos().min(u64::MAX as u128) as u64;
        self.chunk_permit_wait_ns
            .fetch_add(nanos, Ordering::Relaxed);
        self.chunk_permit_wait_count.fetch_add(1, Ordering::Relaxed);
        self.chunk_permit_wait_max_ns
            .fetch_max(nanos, Ordering::Relaxed);
    }

    fn main_call_stalled(&self) {
        self.main_stalls.fetch_add(1, Ordering::SeqCst);
    }

    async fn is_authorized(&self) -> TgResult<bool> {
        self.enter("is_authorized").await?;
        Ok(self.g().authorized)
    }

    async fn export_login_token(&self, _api_id: i32, _api_hash: &str) -> TgResult<LoginToken> {
        self.enter("export_login_token").await?;
        let mut g = self.g();
        if let Some(r) = g.export.pop_front() {
            if matches!(r, Ok(LoginToken::Success { .. })) {
                g.authorized = true;
            }
            return r;
        }
        g.export_counter += 1;
        let token = format!("token-{}", g.export_counter).into_bytes();
        Ok(LoginToken::Token {
            token,
            expires: g.now + g.expiry_secs,
        })
    }

    async fn import_login_token(&self, _dc: i32, _token: Vec<u8>) -> TgResult<LoginToken> {
        self.enter("import_login_token").await?;
        let mut g = self.g();
        let r = g
            .import
            .pop_front()
            .unwrap_or(Ok(LoginToken::Success { dc: Some(4) }));
        if matches!(r, Ok(LoginToken::Success { .. })) {
            g.authorized = true;
        }
        r
    }

    async fn code_info(&self) -> Option<CodeInfo> {
        self.g().code_info
    }

    async fn resend_code(&self) -> TgResult<()> {
        self.enter("resend_code").await?;
        let mut g = self.g();
        if let Some(info) = &mut g.code_info
            && let Some(next) = info.next.take()
        {
            info.via = next;
            info.wait_secs = 0;
        }
        Ok(())
    }

    async fn send_login_email(&self, _email: &str) -> TgResult<()> {
        self.enter("send_login_email").await?;
        if let Some(info) = &mut self.g().code_info {
            info.via = CodeVia::EmailSetupSent;
        }
        Ok(())
    }

    async fn confirm_login_email(&self, _code: &str) -> TgResult<()> {
        self.enter("confirm_login_email").await?;
        if let Some(info) = &mut self.g().code_info {
            info.via = CodeVia::Email;
        }
        Ok(())
    }

    async fn login_token_update(&self) {
        self.update.notified().await;
    }

    async fn request_code(&self, _phone: &str, _api_hash: &str) -> TgResult<()> {
        self.enter("request_code").await?;
        self.g().code.pop_front().unwrap_or(Ok(()))
    }

    async fn sign_in(&self, _code: &str) -> TgResult<SignIn> {
        self.enter("sign_in").await?;
        let mut g = self.g();
        let r = g.sign_in.pop_front().unwrap_or(Ok(SignIn::Done));
        if matches!(r, Ok(SignIn::Done)) {
            g.authorized = true;
        }
        r
    }

    async fn check_password(&self, _password: &str) -> TgResult<()> {
        self.enter("check_password").await?;
        let mut g = self.g();
        let r = g.password.pop_front().unwrap_or(Ok(()));
        if r.is_ok() {
            g.authorized = true;
        }
        r
    }

    async fn log_out(&self) -> TgResult<()> {
        self.enter("log_out").await?;
        let mut g = self.g();
        g.logged_out = true;
        g.authorized = false;
        Ok(())
    }

    async fn account(&self) -> TgResult<(String, String)> {
        self.enter("account").await?;
        Ok(("Test Account".into(), "10000000000".into()))
    }

    async fn is_premium(&self) -> TgResult<bool> {
        self.enter("is_premium").await?;
        Ok(self.g().premium)
    }

    async fn create_channel(&self, title: &str, about: &str) -> TgResult<ChannelInfo> {
        self.enter("create_channel").await?;
        let info = self.seed_channel(title, about);
        let pause = self.g().create_channel_pause.take();
        if let Some((reached, release)) = pause {
            reached.notify_one();
            release.notified().await;
        }
        Ok(info)
    }

    async fn owned_channels(&self) -> TgResult<Vec<ChannelInfo>> {
        self.enter("owned_channels").await?;
        Ok(self.g().channels.clone())
    }

    async fn list_dialogs(&self) -> TgResult<Vec<DialogInfo>> {
        self.enter("list_dialogs").await?;
        Ok(self.g().dialogs.iter().take(2000).cloned().collect())
    }

    async fn list_documents(&self, dialog: i64, limit: usize) -> TgResult<ChatListing> {
        self.enter("list_documents").await?;
        let g = self.g();
        let documents = g
            .messages
            .range((dialog, i32::MIN)..=(dialog, i32::MAX))
            .rev()
            .filter_map(|((_, id), m)| {
                let (_, bytes) = m.doc.as_ref()?;
                Some(ChatDocument {
                    message_id: *id,
                    name: g
                        .document_names
                        .get(&(dialog, *id))
                        .cloned()
                        .unwrap_or_default(),
                    size: bytes.len() as u64,
                    mime_type: g.document_mime_types.get(&(dialog, *id)).cloned(),
                    telefs_owned: crate::storage::is_telefs_caption(&m.text),
                })
            })
            .take(limit)
            .collect();
        Ok(ChatListing {
            documents,
            truncated: false,
        })
    }

    async fn list_new_documents(&self, dialog: i64, after: i32) -> TgResult<ChatListing> {
        self.enter("list_new_documents").await?;
        let g = self.g();
        let documents = g
            .messages
            .range((dialog, after.saturating_add(1))..=(dialog, i32::MAX))
            .rev()
            .filter_map(|((_, id), m)| {
                let (_, bytes) = m.doc.as_ref()?;
                Some(ChatDocument {
                    message_id: *id,
                    name: g
                        .document_names
                        .get(&(dialog, *id))
                        .cloned()
                        .unwrap_or_default(),
                    size: bytes.len() as u64,
                    mime_type: g.document_mime_types.get(&(dialog, *id)).cloned(),
                    telefs_owned: crate::storage::is_telefs_caption(&m.text),
                })
            })
            .collect();
        Ok(ChatListing {
            documents,
            truncated: false,
        })
    }

    async fn list_wanted_documents(
        &self,
        dialog: i64,
        after: i32,
        limit: usize,
        wanted: Wanted,
    ) -> TgResult<ChatListing> {
        let mut listing = if after == 0 {
            self.list_documents(dialog, usize::MAX).await?
        } else {
            self.list_new_documents(dialog, after).await?
        };
        let g = self.g();
        listing.documents.retain(|d| {
            let sent = g.document_dates.get(&(dialog, d.message_id));
            sent.is_none_or(|&sent| sent >= wanted.since)
                && wanted.keeps(&d.name, d.mime_type.as_deref())
        });
        listing.documents.truncate(limit);
        Ok(listing)
    }

    async fn delete_channel(&self, channel: ChannelRef) -> TgResult<()> {
        self.enter("delete_channel").await?;
        let mut g = self.g();
        g.channels.retain(|info| info.channel.id != channel.id);
        g.parts.remove(&channel.id);
        g.messages.retain(|(id, _), _| *id != channel.id);
        g.pinned.remove(&channel.id);
        Ok(())
    }

    async fn set_about(&self, channel: ChannelRef, about: &str) -> TgResult<()> {
        self.enter("set_about").await?;
        let mut g = self.g();
        let c = g
            .channels
            .iter_mut()
            .find(|c| c.channel == channel)
            .ok_or_else(|| rpc(400, "CHANNEL_INVALID"))?;
        c.about = about.into();
        Ok(())
    }

    async fn edit_title(&self, channel: ChannelRef, title: &str) -> TgResult<()> {
        self.enter("set_title").await?;
        let mut g = self.g();
        let c = g
            .channels
            .iter_mut()
            .find(|c| c.channel == channel)
            .ok_or_else(|| rpc(400, "CHANNEL_INVALID"))?;
        if c.title == title {
            return Err(rpc(400, "CHAT_NOT_MODIFIED"));
        }
        c.title = title.to_owned();
        if let Some(dialog) = g.dialogs.iter_mut().find(|dialog| dialog.id == channel.id) {
            dialog.title = title.to_owned();
        }
        Ok(())
    }

    async fn save_file_part(
        &self,
        file_id: i64,
        part: u32,
        total_parts: u32,
        _big: bool,
        bytes: Vec<u8>,
    ) -> TgResult<()> {
        self.save_file_part_shared(file_id, part, total_parts, _big, Arc::new(bytes))
            .await
    }

    async fn save_file_part_shared(
        &self,
        file_id: i64,
        part: u32,
        total_parts: u32,
        _big: bool,
        bytes: Arc<Vec<u8>>,
    ) -> TgResult<()> {
        let now = self.upload_chunks_in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_upload_chunks_in_flight
            .fetch_max(now, Ordering::SeqCst);
        let _upload = UploadChunkGuard(self);
        let byte_count = bytes.len();
        let held = self
            .g()
            .held_upload
            .as_ref()
            .filter(|(content, _)| *content == bytes.as_slice())
            .map(|(_, hold)| hold.clone());
        // outside the lane's stall clock, which would give the chunk up and send it again
        if let Some((reached, mut released)) = held {
            reached.notify_one();
            let _ = released.wait_for(|open| *open).await;
        }
        let (mut stall, mut part_pause) = {
            let mut g = self.g();
            g.upload_part_calls += 1;
            let seq = g.upload_part_calls;
            let stall = g
                .stalled_upload_calls
                .iter()
                .find(|(nth, _)| *nth == seq)
                .map(|(_, pause)| *pause);
            let part_pause = g.paused_upload_parts.remove(&part);
            (stall, part_pause)
        };
        if bytes.is_empty() {
            return Err(rpc(400, "FILE_PART_EMPTY"));
        }
        if bytes.len() as u64 > PART_SIZE {
            return Err(rpc(400, "FILE_PART_TOO_BIG"));
        }
        if part >= total_parts || u64::from(total_parts) > ranges::MAX_PARTS_PREMIUM {
            return Err(rpc(400, "FILE_PART_INVALID"));
        }

        loop {
            let pace = self.upload_control.pace(byte_count, crate::lanes::now());
            tokio::time::sleep(pace).await;
            if let Some(wait) = self.lane_board.pause_error(crate::lanes::now()) {
                return Err(wait);
            }
            let (lane, probe) = self
                .lane_board
                .pick_for_upload(part, &self.lane_progress, byte_count)
                .await;
            let progress = &self.lane_progress[lane];
            let stall_limit = crate::lanes::chunk_stall(progress, byte_count);
            let started = crate::lanes::now();
            let upload = self.save_file_part_on_lane(FakeUploadChunk {
                lane,
                file_id,
                part,
                total_parts,
                bytes: bytes.clone(),
                started,
                stall: stall.take(),
                pause: part_pause.take(),
            });
            let upload = async move {
                let _probe = probe;
                upload.await
            };
            match crate::lanes::answer_within_bytes(progress, stall_limit, byte_count, upload).await
            {
                Some(Ok(FakeUploadResult::Saved(new_part))) => {
                    let fixed = self.g().fixed_upload_connections;
                    if new_part
                        && !fixed
                        && let Some(adjustment) =
                            self.upload_control
                                .succeeded(byte_count, started, crate::lanes::now())
                    {
                        if adjustment.old_connections != adjustment.new_connections {
                            self.lane_board.set_connections(adjustment.new_connections);
                        }
                        tracing::info!(
                            old_connections = adjustment.old_connections,
                            new_connections = adjustment.new_connections,
                            old_window = adjustment.old_window,
                            new_window = adjustment.new_window,
                            reason = adjustment.reason,
                            "adaptive fake upload window changed"
                        );
                    }
                    return Ok(());
                }
                Some(Ok(FakeUploadResult::PoolChanged { old, new })) => {
                    crate::lanes::log_connection_change(old, new, "fake connection reset");
                }
                Some(Err(error)) => {
                    let now = crate::lanes::now();
                    let flood_wait = crate::lanes::flood_wait(&error);
                    if let Some(wait) = crate::lanes::on_chunk_failure(lane, &error) {
                        self.lane_board.park(lane, now + wait);
                    }
                    if let Some(wait) = flood_wait {
                        if self.lane_board.pause_left(now).is_none() {
                            self.flood_waits.fetch_add(1, Ordering::Relaxed);
                        }
                        self.lane_board.pause_all(now + wait);
                    }
                    let fixed = self.g().fixed_upload_connections;
                    if crate::lanes::cuts_pool(&error, false)
                        && (!fixed || flood_wait.is_some())
                        && let Some((old, new)) = if flood_wait.is_some() {
                            self.upload_control.flooded_at(now)
                        } else {
                            self.upload_control.failed_at(now)
                        }
                    {
                        self.lane_board.set_connections(new);
                        crate::lanes::log_connection_change(old, new, "fake upload failure");
                    }
                    return Err(error);
                }
                None => {
                    tracing::warn!(
                        "upload connection {lane}: chunk {part} got no answer within {stall_limit:?}; sending it on another connection"
                    );
                    self.lane_board
                        .park(lane, crate::lanes::now() + stall_limit);
                    if let Some((old_window, new_window)) =
                        self.upload_control.stalled_at(crate::lanes::now())
                    {
                        tracing::info!(
                            old_window,
                            new_window,
                            "fake upload window cut after a stall episode"
                        );
                    }
                    if lane == 0 {
                        self.main_stalls.fetch_add(1, Ordering::Relaxed);
                    }
                    return Err(TgError::Io(format!(
                        "chunk {part} got no answer within {stall_limit:?}"
                    )));
                }
            }
        }
    }
    async fn forward_document(
        &self,
        from: ChannelRef,
        message: i32,
        to: ChannelRef,
        _random_id: i64,
    ) -> TgResult<Option<i32>> {
        self.enter("forward_document").await?;
        let mut g = self.g();
        let stored = g
            .messages
            .get(&(from.id, message))
            .map(|m| Stored {
                text: m.text.clone(),
                doc: m.doc.clone(),
            })
            .ok_or_else(|| rpc(400, "MESSAGE_ID_INVALID"))?;
        let id = g.next_msg;
        g.next_msg += 1;
        g.messages.insert((to.id, id), stored);
        Ok(Some(id))
    }

    async fn send_document(&self, up: DocumentUpload<'_>) -> TgResult<Message> {
        self.enter("send_document").await?;
        let (message, response_delay) = {
            let mut g = self.g();
            if let Some(id) = g
                .published_by_random_id
                .get(&(up.channel.id, up.random_id))
                .copied()
            {
                if g.duplicate_reused_random_ids {
                    return Err(rpc(500, "RANDOM_ID_DUPLICATE"));
                }
                let message = Self::doc_for(&mut g, up.channel.id, id).expect("published message");
                (message, std::time::Duration::ZERO)
            } else {
                let parts = g
                    .parts
                    .get(&up.file_id)
                    .ok_or_else(|| rpc(400, "FILE_PART_X_MISSING"))?;
                if parts.len() as u32 != up.total_parts
                    || (0..up.total_parts).any(|i| !parts.contains_key(&i))
                {
                    return Err(rpc(400, "FILE_PART_X_MISSING"));
                }
                let last = up.total_parts - 1;
                if parts
                    .iter()
                    .any(|(i, b)| *i != last && b.len() as u64 != PART_SIZE)
                {
                    return Err(rpc(400, "FILE_PART_SIZE_CHANGED"));
                }
                if up.big
                    != (parts.values().map(|b| b.len() as u64).sum::<u64>() > ranges::BIG_FILE)
                {
                    // real servers are lenient; the fake insists so tests catch a wrong choice
                    return Err(rpc(400, "FILE_PARTS_INVALID"));
                }
                // whole slices: byte by byte, a debug build on a phone spends seconds on every part
                let bytes = parts
                    .values()
                    .map(Vec::as_slice)
                    .collect::<Vec<_>>()
                    .concat();
                g.parts.remove(&up.file_id);
                g.next_id += 1;
                let doc_id = g.next_id;
                let id = g.next_msg;
                g.next_msg += 1;
                g.messages.insert(
                    (up.channel.id, id),
                    Stored {
                        text: up.caption.into(),
                        doc: Some((doc_id, bytes)),
                    },
                );
                g.document_names
                    .insert((up.channel.id, id), up.name.to_owned());
                g.published_by_random_id
                    .insert((up.channel.id, up.random_id), id);
                (
                    Self::doc_for(&mut g, up.channel.id, id).expect("just inserted"),
                    g.send_document_response_delay,
                )
            }
        };
        let hang = std::mem::take(&mut self.g().hang_next_send_document_response);
        if hang {
            std::future::pending::<()>().await;
        }
        if !response_delay.is_zero() {
            tokio::time::sleep(response_delay).await;
        }
        if self.g().lose_next_send_document_response {
            self.g().lose_next_send_document_response = false;
            return Err(TgError::Io("the response was lost after publish".into()));
        }
        Ok(message)
    }

    async fn send_text(&self, channel: ChannelRef, text: &str) -> TgResult<Message> {
        self.enter("send_text").await?;
        let mut g = self.g();
        let id = g.next_msg;
        g.next_msg += 1;
        g.messages.insert(
            (channel.id, id),
            Stored {
                text: text.into(),
                doc: None,
            },
        );
        Ok(Message {
            id,
            text: text.into(),
            doc: None,
        })
    }

    async fn get_message(&self, channel: ChannelRef, id: i32) -> TgResult<Option<Message>> {
        self.enter("get_message").await?;
        let moved = self.g().dc_on_lookup.remove(&(channel.id, id));
        if let Some(dc) = moved {
            self.set_message_dc(channel.id, id, dc);
        }
        let mut g = self.g();
        // a refetch hands out the *current* file reference
        Ok(Self::doc_for(&mut g, channel.id, id))
    }

    async fn get_messages(&self, channel: ChannelRef, ids: &[i32]) -> TgResult<Vec<Message>> {
        self.enter("get_messages").await?;
        assert!(ids.len() <= 100, "Telegram takes at most 100 ids");
        let mut g = self.g();
        Ok(ids
            .iter()
            .filter_map(|&id| Self::doc_for(&mut g, channel.id, id))
            .collect())
    }

    async fn get_dialog_message(&self, dialog: i64, id: i32) -> TgResult<Option<Message>> {
        self.enter("get_dialog_message").await?;
        let mut g = self.g();
        Ok(Self::doc_for(&mut g, dialog, id))
    }

    async fn find_document_by_marker(
        &self,
        channel: ChannelRef,
        marker: &str,
    ) -> TgResult<Vec<Message>> {
        self.enter("find_document_by_marker").await?;
        let mut g = self.g();
        if g.hidden_marker_searches > 0 {
            g.hidden_marker_searches -= 1;
            return Ok(Vec::new());
        }
        // oldest first, so a copy seeded before the real publication is the first answer
        let mut ids: Vec<i32> = g
            .messages
            .iter()
            .filter(|((chat, _), message)| {
                *chat == channel.id
                    && message.doc.is_some()
                    && message
                        .text
                        .split_ascii_whitespace()
                        .any(|word| word == marker)
            })
            .map(|((_, id), _)| *id)
            .collect();
        ids.sort_unstable();
        Ok(ids
            .into_iter()
            .filter_map(|id| Self::doc_for(&mut g, channel.id, id))
            .collect())
    }

    async fn history_after(&self, channel: ChannelRef, after: i32) -> TgResult<Vec<Message>> {
        self.enter("history_after").await?;
        let mut g = self.g();
        let mut ids: Vec<i32> = g
            .messages
            .keys()
            .filter(|(chat, id)| *chat == channel.id && *id > after)
            .map(|(_, id)| *id)
            .collect();
        ids.sort_unstable();
        Ok(ids
            .into_iter()
            .filter_map(|id| Self::doc_for(&mut g, channel.id, id))
            .collect())
    }

    async fn delete_messages(&self, channel: ChannelRef, ids: &[i32]) -> TgResult<()> {
        self.enter("delete_messages").await?;
        let mut g = self.g();
        for id in ids {
            g.messages.remove(&(channel.id, *id));
            if let Some(p) = g.pinned.get_mut(&channel.id) {
                p.retain(|m| m != id);
            }
        }
        Ok(())
    }

    async fn pin_message(&self, channel: ChannelRef, id: i32) -> TgResult<()> {
        self.enter("pin_message").await?;
        let mut g = self.g();
        if !g.messages.contains_key(&(channel.id, id)) {
            return Err(rpc(400, "MESSAGE_ID_INVALID"));
        }
        g.pinned.entry(channel.id).or_default().push(id);
        Ok(())
    }

    async fn pinned_messages(&self, channel: ChannelRef) -> TgResult<Vec<Message>> {
        self.enter("pinned_messages").await?;
        let mut g = self.g();
        let ids: Vec<i32> = g
            .pinned
            .get(&channel.id)
            .map(|p| p.iter().rev().copied().collect())
            .unwrap_or_default();
        Ok(ids
            .into_iter()
            .filter_map(|id| Self::doc_for(&mut g, channel.id, id))
            .collect())
    }

    async fn import_authorization(&self, dc: i32) -> TgResult<()> {
        self.enter("import_authorization").await?;
        let mut g = self.g();
        if !g.imported_dcs.contains(&dc) {
            g.imported_dcs.push(dc);
        }
        Ok(())
    }

    async fn get_file(
        &self,
        doc: &DocRef,
        dc: Option<i32>,
        offset: u64,
        limit: u32,
    ) -> TgResult<Vec<u8>> {
        self.enter("get_file").await?;
        let mut g = self.g();
        g.file_requests.push((offset, limit, dc));
        if !ranges::valid_get_file(offset, u64::from(limit)) {
            return Err(rpc(
                400,
                if !offset.is_multiple_of(4096) {
                    "OFFSET_INVALID"
                } else {
                    "LIMIT_INVALID"
                },
            ));
        }
        let home = g.doc_dc.get(&doc.id).copied().unwrap_or(2);
        if dc.unwrap_or(doc.dc) != home {
            return Err(TgError::rpc(303, "FILE_MIGRATE", Some(home as u32)));
        }
        if g.dc_authorization_required && home != ACCOUNT_HOME_DC && !g.imported_dcs.contains(&home)
        {
            return Err(rpc(401, "AUTH_KEY_UNREGISTERED"));
        }
        if g.refs
            .get(&doc.id)
            .map(|r| r != &doc.file_reference)
            .unwrap_or(true)
        {
            return Err(rpc(400, "FILE_REFERENCE_EXPIRED"));
        }
        let bytes = g
            .messages
            .values()
            .find_map(|m| m.doc.as_ref().filter(|d| d.0 == doc.id).map(|d| &d.1))
            .ok_or_else(|| rpc(400, "LOCATION_INVALID"))?;
        let start = (offset as usize).min(bytes.len());
        let end = (offset as usize + limit as usize).min(bytes.len());
        Ok(bytes[start..end].to_vec())
    }

    async fn get_file_into(
        &self,
        doc: &DocRef,
        dc: Option<i32>,
        offset: u64,
        limit: u32,
        skip: usize,
        output: &mut [u8],
    ) -> TgResult<usize> {
        self.enter("get_file").await?;
        let mut g = self.g();
        g.file_requests.push((offset, limit, dc));
        if !ranges::valid_get_file(offset, u64::from(limit)) {
            return Err(rpc(
                400,
                if !offset.is_multiple_of(4096) {
                    "OFFSET_INVALID"
                } else {
                    "LIMIT_INVALID"
                },
            ));
        }
        let home = g.doc_dc.get(&doc.id).copied().unwrap_or(2);
        if dc.unwrap_or(doc.dc) != home {
            return Err(TgError::rpc(303, "FILE_MIGRATE", Some(home as u32)));
        }
        if g.dc_authorization_required && home != ACCOUNT_HOME_DC && !g.imported_dcs.contains(&home)
        {
            return Err(rpc(401, "AUTH_KEY_UNREGISTERED"));
        }
        if g.refs
            .get(&doc.id)
            .map(|r| r != &doc.file_reference)
            .unwrap_or(true)
        {
            return Err(rpc(400, "FILE_REFERENCE_EXPIRED"));
        }
        let bytes = g
            .messages
            .values()
            .find_map(|m| m.doc.as_ref().filter(|d| d.0 == doc.id).map(|d| &d.1))
            .ok_or_else(|| rpc(400, "LOCATION_INVALID"))?;
        let cell_start = (offset as usize).min(bytes.len());
        let start = cell_start.saturating_add(skip).min(bytes.len());
        let copied = output.len().min(bytes.len() - start);
        output[..copied].copy_from_slice(&bytes[start..start + copied]);
        g.file_output_ranges
            .push((output.as_ptr() as usize, output.len()));
        Ok(copied)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn fake_transport_lists_documents_beyond_two_thousand_when_requested() {
        let fake = FakeTransport::new();
        for index in 0..2001 {
            fake.seed_document(7, &format!("doc-{index}"), vec![1]);
        }

        let listing = Transport::list_documents(&fake, 7, 2001).await.unwrap();
        assert_eq!(listing.documents.len(), 2001);
    }

    #[test]
    fn chunk_permit_wait_reports_total_count_and_maximum_not_only_a_sum() {
        let fake = FakeTransport::new();
        for wait in [10, 30, 20] {
            Transport::record_chunk_permit_wait(&fake, Duration::from_millis(wait));
        }

        let stats = Transport::upload_stats(&fake);

        assert_eq!(stats.chunk_permit_wait_total, Duration::from_millis(60));
        assert_eq!(stats.chunk_permit_wait_count, 3);
        assert_eq!(stats.chunk_permit_wait_max, Duration::from_millis(30));
    }

    #[tokio::test]
    async fn a_dropped_call_is_not_left_counted_in_flight() {
        // a call abandoned while it waits at a gate ends the same way as a finished one
        let fake = Arc::new(FakeTransport::new());
        fake.close_gate("list_dialogs");
        let waiting = fake.clone();
        let task = tokio::spawn(async move { Transport::list_dialogs(&*waiting).await });
        while fake.in_flight("list_dialogs") == 0 {
            tokio::task::yield_now().await;
        }

        task.abort();
        let _ = task.await;
        assert_eq!(
            fake.in_flight("list_dialogs"),
            0,
            "an abandoned call must not count as in flight"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_lane_that_reset_carries_the_part_once_its_window_has_passed() {
        // a burst that never drops back to the threshold (here 0) resets each lane once: after
        // its reconnect window the same lane must carry the part, not reset again forever
        let fake = FakeTransport::new();
        fake.set_connection_reset_threshold(0, std::time::Duration::from_millis(50));

        assert!(
            Transport::save_file_part(&fake, 1, 0, 1, false, vec![7; 16])
                .await
                .is_err(),
            "the first send lands in the reset burst"
        );
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
        Transport::save_file_part(&fake, 1, 0, 1, false, vec![7; 16])
            .await
            .expect("the lane should carry the part once its reconnect window has passed");
    }

    #[tokio::test(start_paused = true)]
    async fn a_flood_wait_pauses_and_halves_the_shared_chunk_window() {
        let fake = FakeTransport::new();
        fake.set_upload_connections(crate::lanes::MAX_UPLOAD_CONNECTIONS);
        let before = Transport::adaptive_upload_window(&fake).limit();
        assert_eq!(before, crate::lanes::MAX_UPLOAD_CHUNKS_IN_FLIGHT);
        fake.fail_next(
            "save_file_part",
            1,
            TgError::rpc(420, "FLOOD_WAIT", Some(30)),
        );

        let result = Transport::save_file_part(&fake, 1, 0, 1, false, vec![7; 16]).await;

        assert!(result.is_err());
        assert_eq!(Transport::adaptive_upload_window(&fake).limit(), before / 2);
        let stats = Transport::upload_stats(&fake);
        assert_eq!(stats.total_connections, 4);
        assert_eq!(stats.flood_waits, 1);
        assert_eq!(stats.flood_wait_remaining, Duration::from_secs(30));
    }

    /// Telegram tolerates a rate below what the link carries: it has to be found and held, not
    /// run into again after every wait.
    #[tokio::test(start_paused = true)]
    async fn an_upload_settles_below_the_rate_telegram_tolerates() {
        const CHUNK: usize = 512 * 1024;
        const TOLERATED: u64 = 4 << 20;
        let fake = std::sync::Arc::new(FakeTransport::new());
        fake.set_shared_upload_cap(16 << 20);
        fake.set_upload_rate_limit(TOLERATED, 16 << 20, 10);
        let sent = std::sync::Arc::new(AtomicU64::new(0));
        let mut jobs = tokio::task::JoinSet::new();
        for job in 0..32u32 {
            let (fake, sent) = (fake.clone(), sent.clone());
            jobs.spawn(async move {
                for n in 0..125 {
                    let part = n * 32 + job;
                    let data = vec![7; CHUNK];
                    while Transport::save_file_part(&*fake, 1, part, 4000, true, data.clone())
                        .await
                        .is_err()
                    {
                        let left = Transport::upload_stats(&*fake).flood_wait_remaining;
                        tokio::time::sleep(left.max(Duration::from_millis(100))).await;
                    }
                    sent.fetch_add(CHUNK as u64, Ordering::Relaxed);
                }
            });
        }
        tokio::time::sleep(Duration::from_secs(120)).await;
        let floods = Transport::upload_stats(&*fake).flood_waits;
        let bytes = sent.load(Ordering::Relaxed);
        tokio::time::sleep(Duration::from_secs(120)).await;
        let floods = Transport::upload_stats(&*fake).flood_waits - floods;
        let rate = (sent.load(Ordering::Relaxed) - bytes) / 120;
        jobs.abort_all();

        assert!(
            floods <= 3,
            "{floods} flood waits in the second two minutes"
        );
        assert!(rate >= TOLERATED * 6 / 10, "{rate} bytes per second");
        assert!(Transport::upload_stats(&*fake).total_connections >= 4);
    }

    #[tokio::test(start_paused = true)]
    async fn a_timeout_halves_the_window_without_reporting_a_flood() {
        let fake = FakeTransport::new();
        fake.set_upload_connections(crate::lanes::MAX_UPLOAD_CONNECTIONS);
        fake.stall_upload_call(1, Duration::from_secs(50));
        let before = Transport::adaptive_upload_window(&fake).limit();

        assert!(
            Transport::save_file_part(&fake, 1, 0, 1, false, vec![7; 16])
                .await
                .is_err()
        );

        assert_eq!(Transport::adaptive_upload_window(&fake).limit(), before / 2);
        assert_eq!(Transport::upload_stats(&fake).flood_waits, 0);
    }

    #[tokio::test(start_paused = true)]
    async fn a_connection_reset_halves_the_window_while_staying_within_eight_connections() {
        let fake = FakeTransport::new();
        fake.set_upload_connections(crate::lanes::MAX_UPLOAD_CONNECTIONS);
        fake.set_connection_reset_threshold(4, Duration::from_secs(1));
        let before = Transport::adaptive_upload_window(&fake).limit();

        Transport::save_file_part(&fake, 1, 4, 5, false, vec![7; 16])
            .await
            .expect("the fake retries the chunk after resetting one lane");

        let stats = Transport::upload_stats(&fake);
        assert_eq!(Transport::adaptive_upload_window(&fake).limit(), before / 2);
        assert_eq!(stats.total_connections, 4);
        assert!(stats.total_connections <= crate::lanes::MAX_UPLOAD_CONNECTIONS);
        assert_eq!(stats.flood_waits, 0);
    }
}
