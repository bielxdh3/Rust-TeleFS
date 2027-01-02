//! Upload connection selection, parking, and adaptive concurrency.

use crate::error::TgError;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

pub const MIN_UPLOAD_CONNECTIONS: usize = 1;
pub const INITIAL_UPLOAD_CONNECTIONS: usize = 4;
pub const MAX_UPLOAD_CONNECTIONS: usize = 8;
pub const UPLOAD_CHUNKS_IN_FLIGHT_PER_PART: usize = 8;
pub const MAX_UPLOAD_CHUNKS_PER_CONNECTION: usize = 16;
pub const MAX_UPLOAD_CHUNKS_IN_FLIGHT: usize =
    MAX_UPLOAD_CONNECTIONS * MAX_UPLOAD_CHUNKS_PER_CONNECTION;
const INITIAL_UPLOAD_CHUNK_WINDOW: usize =
    INITIAL_UPLOAD_CONNECTIONS * MAX_UPLOAD_CHUNKS_PER_CONNECTION;
const MIN_UPLOAD_CHUNK_WINDOW: usize = MIN_UPLOAD_CONNECTIONS * MAX_UPLOAD_CHUNKS_PER_CONNECTION;
const UPLOAD_WINDOW_STEP: usize = 16;
const RTT_BACKOFF_RATIO: u128 = 5;
const RTT_BACKOFF_DENOMINATOR: u128 = 4;
const STALL_BACKOFF_EPISODE: Duration = Duration::from_secs(10);

/// The shared request gate for all upload parts on one transport. It shrinks without dropping
/// existing work: active chunks finish, and no new chunk starts until the smaller limit allows it.
pub struct UploadWindow {
    state: Mutex<UploadWindowState>,
    changed: tokio::sync::Notify,
}

struct UploadWindowState {
    limit: usize,
    active: usize,
}

impl UploadWindow {
    pub fn new(limit: usize) -> Self {
        Self {
            state: Mutex::new(UploadWindowState {
                limit: limit.clamp(1, MAX_UPLOAD_CHUNKS_IN_FLIGHT),
                active: 0,
            }),
            changed: tokio::sync::Notify::new(),
        }
    }

    fn set_limit(&self, limit: usize) {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .limit = limit.clamp(1, MAX_UPLOAD_CHUNKS_IN_FLIGHT);
        self.changed.notify_waiters();
    }

    pub fn limit(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .limit
    }

    pub async fn acquire_owned(self: &Arc<Self>) -> UploadWindowPermit {
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            {
                let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                if state.active < state.limit {
                    state.active += 1;
                    return UploadWindowPermit {
                        window: self.clone(),
                    };
                }
            }
            changed.await;
        }
    }
}

pub struct UploadWindowPermit {
    window: Arc<UploadWindow>,
}

impl Drop for UploadWindowPermit {
    fn drop(&mut self) {
        let mut state = self
            .window
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        state.active = state.active.saturating_sub(1);
        drop(state);
        self.window.changed.notify_one();
    }
}

/// How long a connection-level error parks the connection that returned it.
const CONNECTION_ERROR_PARK: Duration = Duration::from_secs(5);

/// Longest a flood wait pauses a connection. Telegram's wait is honoured in full; this only
/// keeps `now + wait` far from overflowing an `Instant` (a flood wait is a `u32` of seconds).
const MAX_PARK: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// Lowest timeout before a connection has enough answers to estimate its round trip time.
pub const CHUNK_STALL_FLOOR: Duration = Duration::from_secs(5);
/// Give a lane time to produce its first sample on a slow link. A full 512 KiB chunk therefore
/// gets 41.4 s at cold start, enough for a roughly 100 kbit/s path.
const CHUNK_STALL_INITIAL: Duration = Duration::from_secs(23);
/// Bound the retry delay when the observed round trip is unusually slow or noisy.
pub const CHUNK_STALL_CEILING: Duration = Duration::from_secs(120);
const RTT_HISTORY: usize = 256;
/// Let a fresh lane start a small pipeline while keeping an unmeasured slow lane bounded.
const UNKNOWN_LANE_MAX_PROBES: usize = 2;

/// A full upload chunk.
const FULL_CHUNK: usize = 512 * 1024;

/// `base` stretched for a chunk of `len` bytes: a full chunk gets 80% more time, so a slow
/// uplink shared by eight connections (a 1 Mbit/s one still answers in 34 s) is not mistaken
/// for a dead connection. A tiny chunk keeps the base.
pub fn scaled_for_chunk(base: Duration, len: usize) -> Duration {
    base + base.mul_f64(0.8 * (len as f64 / FULL_CHUNK as f64).min(1.0))
}

/// How long a chunk of `len` bytes may go unanswered on one connection before it is parked.
pub fn chunk_stall(progress: &Progress, len: usize) -> Duration {
    let base = progress
        .round_trip_time()
        .map_or(CHUNK_STALL_INITIAL, |rtt| {
            rtt.checked_mul(4)
                .unwrap_or(CHUNK_STALL_CEILING)
                .max(CHUNK_STALL_FLOOR)
        });
    scaled_for_chunk(base, len)
        .min(CHUNK_STALL_CEILING)
        .max(CHUNK_STALL_FLOOR)
}

/// Start a bounded duplicate after a request exceeds four times the median known peer RTT.
/// Using the peer deadline catches a tail request before its lane's own RTT estimate updates.
#[cfg(any(feature = "grammers", test))]
pub(crate) fn slow_lane_hedge_delay(progress: &[Progress], lane: usize) -> Option<Duration> {
    progress.get(lane)?;
    let mut peers: Vec<_> = progress
        .iter()
        .enumerate()
        .filter(|(index, _)| *index != lane)
        .filter_map(|(_, lane)| lane.round_trip_time())
        .collect();
    if peers.is_empty() {
        return None;
    }
    peers.sort_unstable();
    let far_above_median = peers[peers.len() / 2].saturating_mul(4);
    Some(far_above_median.max(CHUNK_STALL_FLOOR))
}

/// Start one bounded duplicate after `delay`; keep whichever copy succeeds first.
#[cfg(any(feature = "grammers", test))]
pub(crate) async fn first_success_with_optional_hedge<T, E, F1, F2, Make, Stop>(
    first: F1,
    delay: Duration,
    stop_on_error: Stop,
    make_second: Make,
) -> Result<(T, Vec<E>), Vec<E>>
where
    F1: std::future::Future<Output = Result<T, E>>,
    F2: std::future::Future<Output = Result<T, E>>,
    Make: FnOnce() -> Option<F2>,
    Stop: Fn(&E) -> bool,
{
    tokio::pin!(first);
    tokio::select! {
        biased;
        result = &mut first => return result.map(|value| (value, Vec::new())).map_err(|error| vec![error]),
        () = tokio::time::sleep(delay) => {}
    }
    let Some(second) = make_second() else {
        return first
            .await
            .map(|value| (value, Vec::new()))
            .map_err(|error| vec![error]);
    };
    tokio::pin!(second);
    let mut first_finished = false;
    let mut second_finished = false;
    let mut errors = Vec::new();
    loop {
        tokio::select! {
            biased;
            result = &mut first, if !first_finished => match result {
                Ok(value) => return Ok((value, errors)),
                Err(error) if stop_on_error(&error) => {
                    errors.push(error);
                    return Err(errors);
                },
                Err(error) => {
                    first_finished = true;
                    errors.push(error);
                },
            },
            result = &mut second, if !second_finished => match result {
                Ok(value) => return Ok((value, errors)),
                Err(error) if stop_on_error(&error) => {
                    errors.push(error);
                    return Err(errors);
                },
                Err(error) => {
                    second_finished = true;
                    errors.push(error);
                },
            },
        }
        if first_finished && second_finished {
            return Err(errors);
        }
    }
}

/// A request that has waited this many times its limit is stalled even if others are answered:
/// a request lost on a connection that still answers its neighbours would otherwise wait forever.
const CEILING_FACTOR: u32 = 4;

/// The clock of every upload-side timing. It follows tokio's, so paused-time tests move it.
pub(crate) fn now() -> Instant {
    tokio::time::Instant::now().into_std()
}

/// When a path last answered anything, for telling a slow queue from a stuck one. Many chunks
/// share one uplink, so a chunk's own wait measures how many are ahead of it; only silence on the
/// whole path (a lane, or all of a storage's chunk uploads) says it is stuck.
pub struct Progress {
    state: Mutex<ProgressState>,
}

struct ProgressState {
    in_flight: usize,
    in_flight_bytes: usize,
    last_answer: Instant,
    round_trip_time: Option<Duration>,
    upload_rate_bytes_per_sec: Option<u64>,
    round_trips: VecDeque<Duration>,
}

impl Default for Progress {
    fn default() -> Self {
        Self {
            state: Mutex::new(ProgressState {
                in_flight: 0,
                in_flight_bytes: 0,
                last_answer: now(),
                round_trip_time: None,
                upload_rate_bytes_per_sec: None,
                round_trips: VecDeque::new(),
            }),
        }
    }
}

impl Progress {
    fn lock(&self) -> std::sync::MutexGuard<'_, ProgressState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// How long this path has had requests in flight with no answer.
    fn idle(&self) -> Duration {
        let state = self.lock();
        if state.in_flight == 0 {
            return Duration::ZERO;
        }
        now().saturating_duration_since(state.last_answer)
    }

    #[cfg(test)]
    fn answered(&self, round_trip_time: Duration) {
        self.answered_bytes(round_trip_time, 0);
    }

    fn answered_bytes(&self, round_trip_time: Duration, bytes: usize) {
        let mut state = self.lock();
        let finished = now();
        let answer_interval = finished.saturating_duration_since(state.last_answer);
        if bytes > 0 && answer_interval >= Duration::from_millis(5) {
            let rate = ((bytes as u128).saturating_mul(1_000_000_000) / answer_interval.as_nanos())
                .min(u64::MAX as u128) as u64;
            state.upload_rate_bytes_per_sec = Some(
                state
                    .upload_rate_bytes_per_sec
                    .map_or(rate, |previous| previous / 2 + rate / 2),
            );
        }
        state.last_answer = finished;
        state.round_trip_time = Some(state.round_trip_time.map_or(round_trip_time, |current| {
            current.saturating_mul(7).saturating_add(round_trip_time) / 8
        }));
        if state.round_trips.len() == RTT_HISTORY {
            state.round_trips.pop_front();
        }
        state.round_trips.push_back(round_trip_time);
    }

    fn round_trip_time(&self) -> Option<Duration> {
        self.lock().round_trip_time
    }

    fn upload_rate_bytes_per_sec(&self) -> Option<u64> {
        self.lock().upload_rate_bytes_per_sec
    }

    pub(crate) fn in_flight(&self) -> usize {
        self.lock().in_flight
    }

    pub(crate) fn in_flight_bytes(&self) -> usize {
        self.lock().in_flight_bytes
    }

    #[cfg(any(feature = "grammers", test))]
    pub(crate) fn take_round_trip_samples(&self) -> Vec<Duration> {
        self.lock().round_trips.drain(..).collect()
    }
}

pub(crate) fn percentiles(samples: &mut [Duration]) -> Option<(Duration, Duration)> {
    if samples.is_empty() {
        return None;
    }
    samples.sort_unstable();
    let at = |percent: usize| {
        let rank = (samples.len() * percent).div_ceil(100).saturating_sub(1);
        samples[rank.min(samples.len() - 1)]
    };
    Some((at(50), at(95)))
}

/// Wait for `fut`, the answer of one request on `progress`'s path. `None` when the request is
/// stalled: it has waited `limit` and the path has been silent for `limit` too (or it has waited
/// four times that). The request is dropped then; the caller sends it again somewhere else.
pub async fn answer_within<F: std::future::Future>(
    progress: &Progress,
    limit: Duration,
    fut: F,
) -> Option<F::Output> {
    answer_within_bytes(progress, limit, FULL_CHUNK, fut).await
}

/// Like [`answer_within`], accounting for this chunk's actual outstanding bytes.
pub async fn answer_within_bytes<F: std::future::Future>(
    progress: &Progress,
    limit: Duration,
    bytes: usize,
    fut: F,
) -> Option<F::Output> {
    struct InFlight<'a> {
        progress: &'a Progress,
        bytes: usize,
    }
    impl Drop for InFlight<'_> {
        fn drop(&mut self) {
            let mut state = self.progress.lock();
            state.in_flight -= 1;
            state.in_flight_bytes = state.in_flight_bytes.saturating_sub(self.bytes);
        }
    }
    let started = now();
    {
        let mut state = progress.lock();
        if state.in_flight == 0 {
            state.last_answer = started;
        }
        state.in_flight += 1;
        state.in_flight_bytes = state.in_flight_bytes.saturating_add(bytes);
    }
    let _in_flight = InFlight { progress, bytes };
    tokio::pin!(fut);
    let tick = (limit / 10).max(Duration::from_millis(10));
    loop {
        tokio::select! {
            result = &mut fut => {
                progress.answered_bytes(now().saturating_duration_since(started), bytes);
                return Some(result);
            }
            () = tokio::time::sleep(tick) => {
                let waited = now().saturating_duration_since(started);
                if waited >= limit && (progress.idle() >= limit || waited >= limit * CEILING_FACTOR) {
                    return None;
                }
            }
        }
    }
}

/// After a reset burst the pool may not grow for this long, so it does not walk straight back
/// into the connection count that made Telegram reset everything.
pub const GROWTH_COOLDOWN: Duration = Duration::from_secs(60);

/// Failures never cut the pool below this: a burst that killed every connection says nothing
/// about how many Telegram tolerates, and one connection is far too slow to climb back from.
const FAILURE_FLOOR: usize = 2;

/// Errors this close after a decrease belong to the same reset burst and do not halve again.
const ONE_BURST: Duration = Duration::from_secs(5);

/// Two main-connection stall episodes this close together mean the connection is stuck, not slow.
const STALL_PAIR: Duration = Duration::from_secs(120);

/// Stalls this close to the start of an episode are the same episode: one network freeze makes
/// every request in flight time out together.
const SAME_EPISODE: Duration = Duration::from_secs(10);

/// A stall this soon after a rebuild means the rebuild did not help.
const REBUILD_GRACE: Duration = Duration::from_secs(60);

/// What a main-connection stall means for the connection.
#[derive(Debug, PartialEq, Eq)]
pub enum StallVerdict {
    /// The first of an episode, or one more request of an episode already counted.
    Noted,
    /// A second, separate episode soon after the first: drop the connection and reconnect.
    Rebuild,
    /// A stall soon after a rebuild: the new connection is stuck too (the pool may be hung
    /// while reconnecting). Drop it again and say so loudly.
    StillStuck,
}

#[derive(Default)]
struct StallState {
    episode: Option<Instant>,
    rebuilt: Option<Instant>,
}

/// Counts distinct main-connection stall episodes, so a freeze that times out many requests at
/// once is not mistaken for several failures.
#[derive(Default)]
pub struct StallWatch {
    state: Mutex<StallState>,
}

impl StallWatch {
    /// Record a stall at `now`.
    pub fn episode(&self, now: Instant) -> StallVerdict {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let since = |earlier: Instant| now.saturating_duration_since(earlier);
        if state
            .episode
            .is_some_and(|start| since(start) < SAME_EPISODE)
        {
            return StallVerdict::Noted;
        }
        if state.rebuilt.is_some_and(|at| since(at) <= REBUILD_GRACE) {
            *state = StallState {
                episode: Some(now),
                rebuilt: Some(now),
            };
            return StallVerdict::StillStuck;
        }
        if state
            .episode
            .is_some_and(|start| since(start) <= STALL_PAIR)
        {
            *state = StallState {
                episode: Some(now),
                rebuilt: Some(now),
            };
            return StallVerdict::Rebuild;
        }
        state.episode = Some(now);
        StallVerdict::Noted
    }
}

pub struct LaneBoard {
    /// `parked[lane]` is when the connection is free again; index 0 is never set.
    parked: Mutex<Vec<Option<Instant>>>,
    /// A flood wait whose scope is unknown (per connection, per account, per method) pauses
    /// every connection, the main one included, until this instant.
    paused_until: Mutex<Option<Instant>>,
    /// Bounded cold-start probes per connection without an RTT sample.
    probing: Arc<Mutex<Vec<usize>>>,
    connections: AtomicUsize,
    max_connections: usize,
}

impl LaneBoard {
    /// A board for the main connection plus up to `extra` upload senders.
    pub fn new(extra: usize) -> Self {
        let max_connections = extra.saturating_add(1).clamp(1, MAX_UPLOAD_CONNECTIONS);
        Self {
            parked: Mutex::new(vec![None; max_connections]),
            paused_until: Mutex::new(None),
            probing: Arc::new(Mutex::new(vec![0; max_connections])),
            connections: AtomicUsize::new(INITIAL_UPLOAD_CONNECTIONS.min(max_connections)),
            max_connections,
        }
    }

    /// Use between one and the configured maximum number of connections.
    pub fn set_connections(&self, connections: usize) {
        self.connections.store(
            connections.clamp(MIN_UPLOAD_CONNECTIONS, self.max_connections),
            Ordering::Relaxed,
        );
    }

    pub fn connections(&self) -> usize {
        self.connections.load(Ordering::Relaxed)
    }

    /// Choose the free connection with the least predicted drain time for its outstanding bytes.
    /// The chunk index rotates ties so equally loaded lanes stay balanced.
    pub fn pick(
        &self,
        part: u32,
        now: Instant,
        progress: &[Progress],
        chunk_bytes: usize,
    ) -> usize {
        self.pick_avoiding(part, now, progress, chunk_bytes, None)
            .unwrap_or(0)
    }

    /// Pick a connection with a small bounded probe window until each lane has an RTT sample.
    pub async fn pick_for_upload(
        &self,
        part: u32,
        progress: &[Progress],
        chunk_bytes: usize,
    ) -> (usize, Option<LaneProbe>) {
        loop {
            let selected = {
                let parked = self.parked.lock().unwrap_or_else(PoisonError::into_inner);
                let mut probing = self.probing.lock().unwrap_or_else(PoisonError::into_inner);
                let connections = self.connections().min(parked.len()).max(1);
                let first = part as usize % connections;
                let mut samples: Vec<_> = progress
                    .iter()
                    .take(connections)
                    .filter_map(Progress::round_trip_time)
                    .collect();
                samples.sort_unstable();
                let baseline = samples
                    .get(samples.len() / 2)
                    .copied()
                    .unwrap_or(Duration::from_secs(1));
                let probing_unknown = (0..connections).any(|lane| {
                    progress
                        .get(lane)
                        .is_none_or(|p| p.round_trip_time().is_none())
                        && (progress.get(lane).is_some_and(|p| p.in_flight() > 0)
                            || probing[lane] > 0)
                });
                (0..connections)
                    .map(|step| (step, (first + step) % connections))
                    .filter(|(_, lane)| {
                        let lane_progress = progress.get(*lane);
                        let known = lane_progress.and_then(Progress::round_trip_time).is_some();
                        let idle = lane_progress.is_none_or(|p| p.in_flight() == 0);
                        parked[*lane].is_none_or(|until| until <= now())
                            && (known || probing[*lane] < UNKNOWN_LANE_MAX_PROBES)
                            && (!known || !probing_unknown || idle)
                    })
                    .min_by_key(|(step, lane)| {
                        let lane_progress = progress.get(*lane);
                        let known = lane_progress.and_then(Progress::round_trip_time).is_some();
                        let rtt = lane_progress
                            .and_then(Progress::round_trip_time)
                            .unwrap_or(baseline);
                        (
                            usize::from(known),
                            predicted_drain_nanos(lane_progress, chunk_bytes, rtt),
                            rtt,
                            *step,
                        )
                    })
                    .map(|(_, lane)| {
                        let probe = progress
                            .get(lane)
                            .and_then(Progress::round_trip_time)
                            .is_none();
                        if probe {
                            probing[lane] += 1;
                        }
                        (lane, probe)
                    })
            };
            if let Some((lane, probe)) = selected {
                return (
                    lane,
                    probe.then_some(LaneProbe {
                        probing: self.probing.clone(),
                        lane,
                    }),
                );
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Select a distinct connection for an optional duplicate of a delayed chunk.
    pub fn pick_other(
        &self,
        part: u32,
        now: Instant,
        progress: &[Progress],
        chunk_bytes: usize,
        original: usize,
    ) -> Option<usize> {
        self.pick_avoiding(part, now, progress, chunk_bytes, Some(original))
    }

    fn pick_avoiding(
        &self,
        part: u32,
        now: Instant,
        progress: &[Progress],
        chunk_bytes: usize,
        excluded: Option<usize>,
    ) -> Option<usize> {
        let parked = self.parked.lock().unwrap_or_else(PoisonError::into_inner);
        let connections = self.connections().min(parked.len()).max(1);
        let first = part as usize % connections;
        let mut samples: Vec<_> = progress
            .iter()
            .take(connections)
            .filter_map(Progress::round_trip_time)
            .collect();
        samples.sort_unstable();
        let baseline = samples
            .get(samples.len() / 2)
            .copied()
            .unwrap_or(Duration::from_secs(1));
        (0..connections)
            .map(|step| (step, (first + step) % connections))
            .filter(|(_, lane)| {
                Some(*lane) != excluded && parked[*lane].is_none_or(|until| until <= now)
            })
            .min_by_key(|(step, lane)| {
                let lane_progress = progress.get(*lane);
                let rtt = lane_progress
                    .and_then(Progress::round_trip_time)
                    .unwrap_or(baseline);
                (
                    predicted_drain_nanos(lane_progress, chunk_bytes, rtt),
                    rtt,
                    *step,
                )
            })
            .map(|(_, lane)| lane)
    }

    /// Park an upload sender until `until`. The main connection (`0`) cannot be parked.
    pub fn park(&self, lane: usize, until: Instant) {
        if lane == 0 {
            return;
        }
        let mut parked = self.parked.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(slot) = parked.get_mut(lane) {
            *slot = Some(slot.map_or(until, |old| old.max(until)));
        }
    }

    /// Pause every connection until `until`; a later call never shortens an earlier pause.
    pub fn pause_all(&self, until: Instant) {
        let mut paused = self
            .paused_until
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *paused = Some(paused.map_or(until, |old| old.max(until)));
    }

    /// How much of the shared pause is left at `now`.
    pub fn pause_left(&self, now: Instant) -> Option<Duration> {
        let until = (*self
            .paused_until
            .lock()
            .unwrap_or_else(PoisonError::into_inner))?;
        until.checked_duration_since(now).filter(|d| !d.is_zero())
    }

    /// While the shared pause lasts, the flood wait that remains (rounded up to whole seconds)
    /// to answer in place of a request: nothing is sent before the deadline.
    pub fn pause_error(&self, now: Instant) -> Option<TgError> {
        let left = self.pause_left(now)?;
        let secs = left.as_secs() + u64::from(left.subsec_nanos() > 0);
        Some(TgError::rpc(
            420,
            "FLOOD_WAIT",
            Some(secs.min(u64::from(u32::MAX)) as u32),
        ))
    }

    /// How many active connections are parked at `now`.
    pub fn parked(&self, now: Instant) -> usize {
        let parked = self.parked.lock().unwrap_or_else(PoisonError::into_inner);
        parked
            .iter()
            .take(self.connections())
            .skip(1)
            .filter(|slot| slot.is_some_and(|until| until > now))
            .count()
    }
}

fn predicted_drain_nanos(
    progress: Option<&Progress>,
    chunk_bytes: usize,
    fallback_rtt: Duration,
) -> u128 {
    let bytes = progress
        .map_or(0, Progress::in_flight_bytes)
        .saturating_add(chunk_bytes);
    let fallback_rate = ((chunk_bytes as u128).saturating_mul(1_000_000_000)
        / fallback_rtt.as_nanos().max(1))
    .clamp(1, u64::MAX as u128) as u64;
    let rate = progress
        .and_then(Progress::upload_rate_bytes_per_sec)
        .unwrap_or(fallback_rate)
        .max(1);
    (bytes as u128).saturating_mul(1_000_000_000) / u128::from(rate)
}

pub struct LaneProbe {
    probing: Arc<Mutex<Vec<usize>>>,
    lane: usize,
}

impl Drop for LaneProbe {
    fn drop(&mut self) {
        let mut probing = self.probing.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(slot) = probing.get_mut(self.lane) {
            *slot = slot.saturating_sub(1);
        }
    }
}

#[derive(Default)]
struct ChunkBatch {
    /// Disjoint, ordered spans during which a confirmed chunk of this sample was on the wire.
    busy: Vec<(Instant, Instant)>,
    active: Duration,
    bytes: u64,
    samples: usize,
    rtt_nanos: u128,
}

/// Share of the rate that ran into a flood wait that is sent afterwards: the first guess, and
/// each later cut.
const FIRST_PACE: f64 = 0.7;
const PACE_CUT: f64 = 0.8;
/// How often, and by how much, a held rate is tried higher while no flood wait answers.
const PACE_PROBE_EVERY: Duration = Duration::from_secs(10);
const PACE_PROBE: f64 = 1.03;
/// The slowest rate ever held, in bytes per second.
const PACE_FLOOR: f64 = (512 * 1024) as f64;

/// Spaces chunk starts so that the rate Telegram tolerated is held.
struct Pace {
    rate: f64,
    /// When the next chunk may start.
    next: Instant,
    /// The last cut or probe.
    changed: Instant,
}

struct ControllerState {
    /// Set by the first flood wait.
    pace: Option<Pace>,
    connections: usize,
    window: usize,
    last_throughput: Option<f64>,
    last_rtt: Option<Duration>,
    last_window_end: Option<Instant>,
    batch: ChunkBatch,
    /// Connections and bytes per second of the last sample batch that ended at the cap.
    cap_batch: Option<(usize, f64)>,
    /// No growth before this instant (set by a failure).
    no_growth_until: Option<Instant>,
    /// When the pool was last cut.
    last_decrease: Option<Instant>,
    /// When a flood wait last lowered the held rate. Apart from `last_decrease`, which is not set
    /// when the pool has nothing to drop.
    last_pace_cut: Option<Instant>,
    /// Last independent timeout episode that cut the request window.
    last_stall_backoff: Option<Instant>,
}

/// Transfer time a throughput sample covers, at least. Time with no chunk on the wire (waiting
/// for a connection, a flood pause, a retry delay) does not count.
const SAMPLE_INTERVAL: Duration = Duration::from_millis(500);

impl ChunkBatch {
    /// Count `[from, to]` once in the sample's active time. Chunks are confirmed in order, so
    /// only the latest spans can overlap it.
    fn cover(&mut self, mut from: Instant, mut to: Instant) {
        while let Some(&(start, end)) = self.busy.last()
            && end >= from
        {
            self.busy.pop();
            self.active -= end.saturating_duration_since(start);
            from = from.min(start);
            to = to.max(end);
        }
        if to > from {
            self.busy.push((from, to));
            self.active += to.duration_since(from);
        }
    }
}

/// Shared AIMD policy for the production and fake upload transports.
pub struct UploadController {
    state: Mutex<ControllerState>,
    lowest: AtomicUsize,
    window: Arc<UploadWindow>,
}

impl Default for UploadController {
    fn default() -> Self {
        Self {
            state: Mutex::new(ControllerState {
                pace: None,
                connections: INITIAL_UPLOAD_CONNECTIONS,
                window: INITIAL_UPLOAD_CHUNK_WINDOW,
                last_throughput: None,
                last_rtt: None,
                last_window_end: None,
                batch: ChunkBatch::default(),
                cap_batch: None,
                no_growth_until: None,
                last_decrease: None,
                last_pace_cut: None,
                last_stall_backoff: None,
            }),
            lowest: AtomicUsize::new(INITIAL_UPLOAD_CONNECTIONS),
            window: Arc::new(UploadWindow::new(INITIAL_UPLOAD_CHUNK_WINDOW)),
        }
    }
}

impl UploadController {
    pub fn connections(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .connections
    }

    pub fn window(&self) -> Arc<UploadWindow> {
        self.window.clone()
    }

    pub fn window_limit(&self) -> usize {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state
            .window
            .min(state.connections * MAX_UPLOAD_CHUNKS_PER_CONNECTION)
    }

    pub(crate) fn set_connections(&self, connections: usize) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.connections = connections.clamp(MIN_UPLOAD_CONNECTIONS, MAX_UPLOAD_CONNECTIONS);
        state.window = state
            .connections
            .saturating_mul(MAX_UPLOAD_CHUNKS_PER_CONNECTION)
            .min(MAX_UPLOAD_CHUNKS_IN_FLIGHT);
        state.last_throughput = None;
        state.last_rtt = None;
        state.last_window_end = None;
        state.batch = ChunkBatch::default();
        self.lowest.store(state.connections, Ordering::Relaxed);
        self.window.set_limit(state.window);
    }

    pub(crate) fn set_window_limit(&self, limit: usize) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.window = limit.clamp(MIN_UPLOAD_CHUNK_WINDOW, MAX_UPLOAD_CHUNKS_IN_FLIGHT);
        state.batch = ChunkBatch::default();
        state.last_throughput = None;
        state.last_rtt = None;
        state.last_window_end = None;
        self.window.set_limit(
            state
                .window
                .min(state.connections * MAX_UPLOAD_CHUNKS_PER_CONNECTION),
        );
    }

    pub fn lowest_connections(&self) -> usize {
        self.lowest.load(Ordering::Relaxed)
    }

    /// The last fixed-size chunk batch that ended with the pool at its cap, reported once.
    pub fn take_cap_batch(&self) -> Option<(usize, f64)> {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .cap_batch
            .take()
    }

    /// Record one confirmed chunk, on the wire from `started` to `finished`. A sample ends at the
    /// first confirmation after [`SAMPLE_INTERVAL`] of transfer time (and no fewer chunks than
    /// fill the pool once); the pool grows only when its throughput exceeds the previous one's.
    pub fn succeeded(
        &self,
        bytes: usize,
        started: Instant,
        finished: Instant,
    ) -> Option<UploadAdjustment> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let target_samples = state.connections * UPLOAD_CHUNKS_IN_FLIGHT_PER_PART;
        let previous_window_end = state.last_window_end;
        {
            let batch = &mut state.batch;
            let from = previous_window_end.map_or(started, |previous| started.max(previous));
            batch.cover(from, finished);
            batch.bytes = batch.bytes.saturating_add(bytes as u64);
            batch.samples += 1;
            batch.rtt_nanos = batch
                .rtt_nanos
                .saturating_add(finished.saturating_duration_since(started).as_nanos());
            if batch.samples < target_samples || batch.active < SAMPLE_INTERVAL {
                return None;
            }
        }

        let window_end = previous_window_end.map_or(finished, |previous| finished.max(previous));
        let batch_bytes = state.batch.bytes;
        let batch_samples = state.batch.samples;
        let batch_rtt_nanos = state.batch.rtt_nanos;
        let elapsed = state.batch.active;
        let throughput = batch_bytes as f64 / elapsed.as_secs_f64();
        let throughput_grew = state
            .last_throughput
            .is_none_or(|previous| throughput > previous * 1.01);
        let average_rtt = Duration::from_nanos(
            (batch_rtt_nanos / batch_samples as u128).min(u64::MAX as u128) as u64,
        );
        let rtt_grew_without_gain = state.last_rtt.is_some_and(|previous| {
            average_rtt.as_nanos() * RTT_BACKOFF_DENOMINATOR
                > previous.as_nanos() * RTT_BACKOFF_RATIO
                && !throughput_grew
        });
        let old_connections = state.connections;
        let old_window = state
            .window
            .min(state.connections * MAX_UPLOAD_CHUNKS_PER_CONNECTION);
        state.last_throughput = Some(throughput);
        state.last_rtt = Some(average_rtt);
        state.last_window_end = Some(window_end);
        if state.connections >= MAX_UPLOAD_CONNECTIONS {
            state.cap_batch = Some((state.connections, throughput));
        }
        state.batch = ChunkBatch::default();

        if rtt_grew_without_gain && state.window > MIN_UPLOAD_CHUNK_WINDOW {
            state.window = (state.window * (RTT_BACKOFF_DENOMINATOR as usize - 1)
                / RTT_BACKOFF_DENOMINATOR as usize)
                .max(MIN_UPLOAD_CHUNK_WINDOW);
            let new_window = state
                .window
                .min(state.connections * MAX_UPLOAD_CHUNKS_PER_CONNECTION);
            self.window.set_limit(new_window);
            return Some(UploadAdjustment {
                old_connections,
                new_connections: state.connections,
                old_window,
                new_window,
                reason: "rising chunk RTT without a throughput gain",
            });
        }

        let cooling_down = state.no_growth_until.is_some_and(|until| finished < until);
        if throughput_grew && !cooling_down && state.window < MAX_UPLOAD_CHUNKS_IN_FLIGHT {
            if state.connections < MAX_UPLOAD_CONNECTIONS {
                state.connections += 1;
            }
            state.window = state
                .window
                .saturating_add(UPLOAD_WINDOW_STEP)
                .min(MAX_UPLOAD_CHUNKS_IN_FLIGHT);
            let new_window = state
                .window
                .min(state.connections * MAX_UPLOAD_CHUNKS_PER_CONNECTION);
            self.window.set_limit(new_window);
            return Some(UploadAdjustment {
                old_connections,
                new_connections: state.connections,
                old_window,
                new_window,
                reason: "higher-throughput chunk window",
            });
        }
        None
    }

    /// A connection reset, EOF, or FLOOD_WAIT cuts concurrency in half (once per burst, never below
    /// two), clears the partial
    /// partial chunk batch and stops growth for `GROWTH_COOLDOWN`.
    pub fn failed(&self) -> Option<(usize, usize)> {
        self.failed_at(now())
    }

    pub fn failed_at(&self, now: Instant) -> Option<(usize, usize)> {
        self.cut_at(now, FAILURE_FLOOR)
    }

    /// A flood wait is about the rate, not about a connection: the rate is lowered and held, and
    /// the pool is not cut below the size it starts with.
    pub fn flooded_at(&self, now: Instant) -> Option<(usize, usize)> {
        {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            let repeated = state
                .last_pace_cut
                .is_some_and(|last| now.saturating_duration_since(last) < ONE_BURST);
            let measured = match &state.pace {
                Some(pace) => Some(pace.rate * PACE_CUT),
                None => state.last_throughput.map(|rate| rate * FIRST_PACE),
            };
            if let Some(rate) = measured.filter(|_| !repeated) {
                state.last_pace_cut = Some(now);
                state.pace = Some(Pace {
                    rate: rate.max(PACE_FLOOR),
                    next: now,
                    changed: now,
                });
            }
        }
        self.cut_at(now, INITIAL_UPLOAD_CONNECTIONS)
    }

    /// How long a chunk of `bytes` waits before it starts, so that the held rate is not passed.
    pub fn pace(&self, bytes: usize, now: Instant) -> Duration {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(pace) = state.pace.as_mut() else {
            return Duration::ZERO;
        };
        if now.saturating_duration_since(pace.changed) >= PACE_PROBE_EVERY {
            pace.rate *= PACE_PROBE;
            pace.changed = now;
        }
        let start = pace.next.max(now);
        pace.next = start + Duration::from_secs_f64(bytes as f64 / pace.rate);
        start.saturating_duration_since(now)
    }

    fn cut_at(&self, now: Instant, floor: usize) -> Option<(usize, usize)> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.no_growth_until = Some(now + GROWTH_COOLDOWN);
        let old = state.connections;
        let new = (old / 2).max(floor).min(old);
        let same_burst = state
            .last_decrease
            .is_some_and(|last| now.saturating_duration_since(last) < ONE_BURST);
        if new == old || same_burst {
            return None;
        }
        state.last_decrease = Some(now);
        state.connections = new;
        state.window = (state.window / 2).max(MIN_UPLOAD_CHUNK_WINDOW);
        state.batch = ChunkBatch::default();
        state.last_throughput = None;
        state.last_rtt = None;
        state.last_window_end = Some(now);
        self.window.set_limit(
            state
                .window
                .min(state.connections * MAX_UPLOAD_CHUNKS_PER_CONNECTION),
        );
        self.lowest.fetch_min(new, Ordering::Relaxed);
        Some((old, new))
    }

    /// A timed-out request cuts the chunk window by half once per independent stall episode.
    pub fn stalled_at(&self, now: Instant) -> Option<(usize, usize)> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state
            .last_stall_backoff
            .is_some_and(|last| now.saturating_duration_since(last) < STALL_BACKOFF_EPISODE)
        {
            return None;
        }
        let old = state
            .window
            .min(state.connections * MAX_UPLOAD_CHUNKS_PER_CONNECTION);
        if old <= MIN_UPLOAD_CHUNK_WINDOW {
            return None;
        }
        state.last_stall_backoff = Some(now);
        state.window = (state.window / 2).max(MIN_UPLOAD_CHUNK_WINDOW);
        state.batch = ChunkBatch::default();
        state.last_throughput = None;
        state.last_rtt = None;
        state.last_window_end = Some(now);
        let new = state
            .window
            .min(state.connections * MAX_UPLOAD_CHUNKS_PER_CONNECTION);
        self.window.set_limit(new);
        Some((old, new))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UploadAdjustment {
    pub old_connections: usize,
    pub new_connections: usize,
    pub old_window: usize,
    pub new_window: usize,
    pub reason: &'static str,
}

pub fn log_connection_change(old: usize, new: usize, reason: &str) {
    tracing::info!("upload connections {old} -> {new}: {reason}");
}

/// The sender that really carries a chunk planned for `lane`, given how many upload senders
/// exist (`None`: the session has no key to make them with). A chunk that falls back to the
/// main connection must be counted, parked and judged as the main connection's.
pub fn effective_lane(lane: usize, senders: Option<usize>) -> usize {
    match senders {
        Some(n) if lane <= n => lane,
        _ => 0,
    }
}

/// How long a failure of a chunk on `lane` parks that connection: `None` when it must reach
/// the caller (the main connection cannot be parked, and a rejected chunk is not about the
/// connection).
pub fn on_chunk_failure(lane: usize, error: &TgError) -> Option<Duration> {
    if lane == 0 { None } else { park_for(error) }
}

/// Whether a chunk failure cuts the upload pool. A stall is a silent connection (or a saturated
/// uplink), not a reset: it parks its connection, and a repeated stall rebuilds that connection.
pub fn cuts_pool(error: &TgError, stalled: bool) -> bool {
    !stalled && park_for(error).is_some()
}

/// The upload senders (indexes into the sender list, where index 0 is lane 1) that a pool of
/// `connections` never picks. They are closed, not only skipped.
pub fn idle_upload_lanes(connections: usize, upload_senders: usize) -> std::ops::Range<usize> {
    let used = connections.saturating_sub(1).min(upload_senders);
    used..upload_senders
}

/// Whether a refused key on upload connection `lane` means its copy of the session is stale: the
/// connection is then rebuilt from the session. The main connection uses the session's own key.
pub fn rebuilds_upload_connection(lane: usize, error: &TgError) -> bool {
    lane != 0 && error.name() == Some("AUTH_KEY_UNREGISTERED")
}

/// Stall episodes of each upload connection, counted the way the main connection's are.
pub struct LaneStalls {
    watches: Vec<StallWatch>,
}

impl LaneStalls {
    pub fn new() -> Self {
        Self {
            watches: (0..MAX_UPLOAD_CONNECTIONS)
                .map(|_| StallWatch::default())
                .collect(),
        }
    }

    /// Record a stall of upload connection `lane` (1 and up; the main connection has its own watch).
    pub fn stalled(&self, lane: usize, now: Instant) -> StallVerdict {
        self.watches
            .get(lane)
            .map_or(StallVerdict::Noted, |watch| watch.episode(now))
    }
}

impl Default for LaneStalls {
    fn default() -> Self {
        Self::new()
    }
}

/// How long an error parks the connection it happened on, or `None` when it is not about the
/// connection (a rejected chunk, say) and must surface as usual.
pub fn park_for(error: &TgError) -> Option<Duration> {
    flood_wait(error).or_else(|| matches!(error, TgError::Io(_)).then_some(CONNECTION_ERROR_PARK))
}

/// The wait a FLOOD_WAIT asks for, in full (Telegram's wait is never shortened).
pub fn flood_wait(error: &TgError) -> Option<Duration> {
    match error {
        TgError::Rpc {
            code: 420,
            name,
            value,
        } if name == "FLOOD_WAIT" || name == "FLOOD_PREMIUM_WAIT" => {
            Some(Duration::from_secs(u64::from(value.unwrap_or(5))).min(MAX_PARK))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests;
