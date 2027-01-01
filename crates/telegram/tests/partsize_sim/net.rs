//! The modelled Telegram: the fake transport, plus the causes of trouble it does not have.
//!
//! Chunk splitting, connections, the chunk window and the reaction to a flood wait are the fake's
//! and the storage's. This adds the message limit, dropped connections and lost parts, counts the
//! waits, and sits out each retryable error itself, with seeded jitter, so that the storage's
//! random jitter never runs: the same seed gives the same times.

use std::sync::{Arc, Mutex};
use std::time::Duration;
use telefs_telegram::error::TgError;
use telefs_telegram::lanes::UploadWindow;
use telefs_telegram::testing::FakeTransport;
use telefs_telegram::transport::*;
use tokio::sync::Semaphore;
use tokio::time::{Instant, sleep};

pub const MIB: u64 = 1 << 20;
pub const CHUNK: u64 = 512 * 1024;
/// The storage's own budgets (`StorageConfig::default`), kept by the retries done here.
const MAX_FLOODS: u32 = 8;
const MAX_RETRIES: u32 = 5;

#[derive(Clone, Copy, Debug)]
pub enum Link {
    /// One uplink shared by every connection, in bytes per second.
    Shared(u64),
    /// Each of up to 8 connections sends at this many bytes per second.
    PerConnection(u64),
}

#[derive(Clone, Copy, Debug)]
pub struct Bucket {
    /// Units per second the server tolerates (bytes, or messages).
    pub per_sec: f64,
    /// Units it lets through before it starts counting.
    pub burst: f64,
    pub wait_secs: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct Net {
    pub link: Link,
    /// Latency added to every request.
    pub rtt: Duration,
    /// What publishing a document takes beyond one request.
    pub publish_extra: Duration,
    /// FLOOD_PREMIUM_WAIT when chunk bytes arrive faster than this.
    pub bytes_limit: Option<Bucket>,
    /// FLOOD_WAIT when documents are published faster than this.
    pub message_limit: Option<Bucket>,
    /// One connection drops per this many bytes sent.
    pub drop_every: Option<u64>,
    /// One part in flight is lost (all of it is sent again) per this many bytes sent.
    pub lose_part_every: Option<u64>,
}

impl Net {
    /// No limit, no failure.
    pub fn quiet() -> Self {
        Net {
            link: Link::Shared(23_500_000),
            rtt: Duration::from_millis(200),
            publish_extra: Duration::from_millis(300),
            bytes_limit: None,
            message_limit: None,
            drop_every: None,
            lose_part_every: None,
        }
    }
}

#[derive(Default)]
struct State {
    rng: u64,
    next_drop: u64,
    next_loss: u64,
    tokens: f64,
    refilled: Option<Instant>,
    /// Every flood wait answered, as `(from, until)`.
    waits: Vec<(Instant, Instant)>,
    publish_attempts: u64,
    published: u64,
}

pub struct SimTransport {
    pub fake: Arc<FakeTransport>,
    net: Net,
    state: Mutex<State>,
}

/// splitmix64
fn next(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Switches the injected limits and failures.
const INJECT: bool = false;

impl SimTransport {
    pub fn new(net: Net, seed: u64) -> Self {
        let fake = Arc::new(FakeTransport::new());
        fake.set_latency(net.rtt);
        match net.link {
            Link::Shared(rate) => fake.set_shared_upload_cap(rate),
            Link::PerConnection(rate) => fake.set_connection_cap(8, rate),
        }
        if let Some(l) = net.bytes_limit.filter(|_| INJECT) {
            fake.set_upload_rate_limit(l.per_sec as u64, l.burst as u64, l.wait_secs);
        }
        let mut rng = seed;
        // the first failure lands anywhere in the first interval: that is what the seed varies
        let mut first =
            |every: Option<u64>| every.map_or(u64::MAX, |every| next(&mut rng) % every.max(1) + 1);
        let (next_drop, next_loss) = (first(net.drop_every), first(net.lose_part_every));
        Self {
            fake,
            net,
            state: Mutex::new(State {
                rng,
                next_drop,
                next_loss,
                tokens: net.message_limit.map_or(0.0, |l| l.burst),
                ..State::default()
            }),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    fn jitter(&self, max_ms: u64) -> Duration {
        Duration::from_millis(next(&mut self.state().rng) % (max_ms + 1))
    }

    /// Chunk requests that reached a connection.
    pub fn chunk_requests(&self) -> u64 {
        self.fake.lane_upload_attempts().iter().sum()
    }

    pub fn publish_attempts(&self) -> u64 {
        self.state().publish_attempts
    }

    pub fn messages(&self) -> u64 {
        self.state().published
    }

    /// `(number of waits, their total)`: overlapping waits are one wait for the person.
    pub fn waits(&self) -> (u64, Duration) {
        let mut waits = self.state().waits.clone();
        waits.sort();
        let (mut count, mut total, mut end) = (0, Duration::ZERO, None::<Instant>);
        for (from, until) in waits {
            match end {
                Some(e) if from <= e => {
                    total += until.saturating_duration_since(e);
                    end = Some(e.max(until));
                }
                _ => {
                    count += 1;
                    total += until - from;
                    end = Some(until);
                }
            }
        }
        (count, total)
    }

    /// Record a flood wait and sit it out.
    async fn sit_out(&self, secs: u32) {
        let now = Instant::now();
        let wait = Duration::from_secs(secs.into());
        self.state().waits.push((now, now + wait));
        sleep(wait + self.jitter(1000)).await;
    }

    async fn back_off(&self, attempt: u32) {
        let exp = Duration::from_millis(500) * 2u32.pow(attempt - 1);
        sleep(exp.min(Duration::from_secs(30)) + self.jitter(250)).await;
    }

    /// Whether the failure scheduled at `next` is due once `sent` bytes went out.
    fn due(next: &mut u64, every: Option<u64>, sent: u64) -> bool {
        match every {
            Some(every) if INJECT && sent >= *next => {
                *next += every;
                true
            }
            _ => false,
        }
    }

    /// Seconds to wait if the message limit refuses a publication now.
    fn message_refused(&self) -> Option<u32> {
        let limit = self.net.message_limit.filter(|_| INJECT)?;
        let mut s = self.state();
        let now = Instant::now();
        let since = s.refilled.map_or(Duration::ZERO, |at| now - at);
        s.tokens = (s.tokens + since.as_secs_f64() * limit.per_sec).min(limit.burst);
        s.refilled = Some(now);
        if s.tokens < 1.0 {
            return Some(limit.wait_secs);
        }
        s.tokens -= 1.0;
        None
    }
}

fn flood_secs(e: &TgError) -> Option<u32> {
    match e {
        TgError::Rpc {
            code: 420, value, ..
        } => Some(value.unwrap_or(1)),
        _ => None,
    }
}

impl Transport for SimTransport {
    fn upload_slots(&self) -> Arc<Semaphore> {
        self.fake.upload_slots()
    }

    fn adaptive_upload_window(&self) -> Arc<UploadWindow> {
        self.fake.adaptive_upload_window()
    }

    fn upload_stats(&self) -> UploadTransportStats {
        self.fake.upload_stats()
    }

    fn flood_wait_remaining(&self) -> Duration {
        Transport::flood_wait_remaining(&*self.fake)
    }

    fn note_flood_wait(&self) {
        self.fake.note_flood_wait();
    }

    fn record_chunk_permit_wait(&self, wait: Duration) {
        self.fake.record_chunk_permit_wait(wait);
    }

    async fn save_file_part(
        &self,
        file_id: i64,
        part: u32,
        total_parts: u32,
        big: bool,
        bytes: Vec<u8>,
    ) -> TgResult<()> {
        self.save_file_part_shared(file_id, part, total_parts, big, Arc::new(bytes))
            .await
    }

    async fn save_file_part_shared(
        &self,
        file_id: i64,
        part: u32,
        total_parts: u32,
        big: bool,
        bytes: Arc<Vec<u8>>,
    ) -> TgResult<()> {
        let (mut floods, mut retries) = (0, 0);
        loop {
            // a running pause holds the chunk without a request
            let paused = Transport::flood_wait_remaining(&*self.fake);
            if !paused.is_zero() {
                sleep(paused + self.jitter(1000)).await;
                continue;
            }
            let sent = self.chunk_requests() * CHUNK;
            let (lose, cut) = {
                let mut s = self.state();
                (
                    Self::due(&mut s.next_loss, self.net.lose_part_every, sent),
                    Self::due(&mut s.next_drop, self.net.drop_every, sent),
                )
            };
            if lose {
                // the queue's first retry delay, then the whole part again
                sleep(Duration::from_secs(2)).await;
                return Err(TgError::rpc(400, "FILE_PART_X_MISSING", None));
            }
            if cut {
                self.fake.fail_next(
                    "save_file_part",
                    1,
                    TgError::Io("the connection dropped".into()),
                );
            }
            let answer = self
                .fake
                .save_file_part_shared(file_id, part, total_parts, big, bytes.clone())
                .await;
            let Err(e) = answer else { return Ok(()) };
            if let Some(secs) = flood_secs(&e)
                && floods < MAX_FLOODS
            {
                floods += 1;
                self.sit_out(secs).await;
            } else if matches!(e, TgError::Io(_)) && retries < MAX_RETRIES {
                retries += 1;
                self.back_off(retries).await;
            } else {
                return Err(e);
            }
        }
    }

    async fn send_document(&self, up: DocumentUpload<'_>) -> TgResult<Message> {
        let mut retries = 0;
        loop {
            self.state().publish_attempts += 1;
            if let Some(secs) = self.message_refused() {
                self.sit_out(secs).await;
                continue;
            }
            sleep(self.net.publish_extra).await;
            match self.fake.send_document(up).await {
                Ok(message) => {
                    self.state().published += 1;
                    return Ok(message);
                }
                Err(TgError::Io(_)) if retries < MAX_RETRIES => {
                    retries += 1;
                    self.back_off(retries).await;
                }
                Err(e) => return Err(e),
            }
        }
    }

    async fn is_authorized(&self) -> TgResult<bool> {
        self.fake.is_authorized().await
    }
    async fn export_login_token(&self, id: i32, hash: &str) -> TgResult<LoginToken> {
        self.fake.export_login_token(id, hash).await
    }
    async fn import_login_token(&self, dc: i32, token: Vec<u8>) -> TgResult<LoginToken> {
        self.fake.import_login_token(dc, token).await
    }
    async fn login_token_update(&self) {
        self.fake.login_token_update().await;
    }
    async fn request_code(&self, phone: &str, hash: &str) -> TgResult<()> {
        self.fake.request_code(phone, hash).await
    }
    async fn sign_in(&self, code: &str) -> TgResult<SignIn> {
        self.fake.sign_in(code).await
    }
    async fn check_password(&self, password: &str) -> TgResult<()> {
        self.fake.check_password(password).await
    }
    async fn log_out(&self) -> TgResult<()> {
        self.fake.log_out().await
    }
    async fn is_premium(&self) -> TgResult<bool> {
        self.fake.is_premium().await
    }
    async fn create_channel(&self, title: &str, about: &str) -> TgResult<ChannelInfo> {
        self.fake.create_channel(title, about).await
    }
    async fn owned_channels(&self) -> TgResult<Vec<ChannelInfo>> {
        self.fake.owned_channels().await
    }
    async fn list_dialogs(&self) -> TgResult<Vec<DialogInfo>> {
        self.fake.list_dialogs().await
    }
    async fn list_documents(&self, dialog: i64, limit: usize) -> TgResult<ChatListing> {
        self.fake.list_documents(dialog, limit).await
    }
    async fn delete_channel(&self, channel: ChannelRef) -> TgResult<()> {
        self.fake.delete_channel(channel).await
    }
    async fn set_about(&self, channel: ChannelRef, about: &str) -> TgResult<()> {
        self.fake.set_about(channel, about).await
    }
    async fn send_text(&self, channel: ChannelRef, text: &str) -> TgResult<Message> {
        self.fake.send_text(channel, text).await
    }
    async fn get_message(&self, channel: ChannelRef, id: i32) -> TgResult<Option<Message>> {
        self.fake.get_message(channel, id).await
    }
    async fn get_messages(&self, channel: ChannelRef, ids: &[i32]) -> TgResult<Vec<Message>> {
        self.fake.get_messages(channel, ids).await
    }
    async fn find_document_by_marker(
        &self,
        channel: ChannelRef,
        marker: &str,
    ) -> TgResult<Vec<Message>> {
        self.fake.find_document_by_marker(channel, marker).await
    }
    async fn history_after(&self, channel: ChannelRef, after: i32) -> TgResult<Vec<Message>> {
        self.fake.history_after(channel, after).await
    }
    async fn delete_messages(&self, channel: ChannelRef, ids: &[i32]) -> TgResult<()> {
        self.fake.delete_messages(channel, ids).await
    }
    async fn pin_message(&self, channel: ChannelRef, id: i32) -> TgResult<()> {
        self.fake.pin_message(channel, id).await
    }
    async fn pinned_messages(&self, channel: ChannelRef) -> TgResult<Vec<Message>> {
        self.fake.pinned_messages(channel).await
    }
    async fn import_authorization(&self, dc: i32) -> TgResult<()> {
        self.fake.import_authorization(dc).await
    }
    async fn get_file(
        &self,
        doc: &DocRef,
        dc: Option<i32>,
        offset: u64,
        limit: u32,
    ) -> TgResult<Vec<u8>> {
        self.fake.get_file(doc, dc, offset, limit).await
    }
}
