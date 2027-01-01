//! Streaming reader over a range of a cache file. It hashes the data per block (and as a
//! whole) while it flows to the remote, and aborts if the file changed meanwhile.

use crate::cache::MemoryReader;
use crate::crypto::{BlockCipher, BlockMeta};
use crate::fsio::read_into_zero_filled;
use crate::storage::UploadId;
use std::fs::File;
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, ReadBuf};

/// Per-node state shared by writers and the uploader.
#[derive(Default)]
pub(crate) struct NodeState {
    /// Bumped by every content mutation; lets the uploader detect writes during an upload.
    pub epoch: u64,
    /// An upload job in staged/queued/uploading state exists for the current dirty data.
    pub staged: bool,
    /// An import is replacing the file: writes and truncations are refused until it ends (F15).
    pub importing: bool,
    /// A write applied in several chunks is under way: nothing is published until it ends.
    pub partial_write: bool,
    /// An upload put off publishing because of `partial_write`.
    pub publish_deferred: bool,
    /// The dirty cache file has bytes written since its last fsync (mirrors the durable flag).
    pub unsynced: bool,
    /// Recent mutations as `(epoch after the last of them, first byte, end)`, oldest first.
    /// Mutations inside one [`WRITE_GRAIN`] in a row share an entry.
    writes: Vec<(u64, u64, u64)>,
    /// Mutations up to this epoch are forgotten: a question about them answers "changed".
    forgotten: u64,
    /// See [`WRITE_GRAIN`]; 0 means that default.
    grain: u64,
}

/// Mutations remembered; past it, the older half is forgotten. A long copy keeps going while
/// its parts upload, and forgetting everything at once made every part in flight look changed
/// (and be sent again).
const WRITE_LOG: usize = 8192;

/// Consecutive mutations inside one aligned grain (by default a mebibyte; a volume uses its block
/// size) share a log entry, so small sequential writes cost one entry per grain. Parts are whole
/// blocks, so a part is never reported changed by a write outside it.
const WRITE_GRAIN: u64 = 1 << 20;

impl NodeState {
    /// A state whose write log merges mutations within `grain` bytes (the volume's block size).
    pub fn with_grain(grain: u64) -> Self {
        Self {
            grain,
            ..Self::default()
        }
    }

    /// A content mutation of `[from, to)`.
    pub fn bump(&mut self, from: u64, to: u64) {
        self.epoch += 1;
        let g = if self.grain == 0 {
            WRITE_GRAIN
        } else {
            self.grain
        };
        let grain = |a: u64, b: u64| (b > a && a / g == (b - 1) / g).then_some(a / g);
        if let Some(last) = self.writes.last_mut()
            && grain(from, to).is_some()
            && grain(last.1, last.2) == grain(from, to)
        {
            *last = (self.epoch, last.1.min(from), last.2.max(to));
            return;
        }
        self.writes.push((self.epoch, from, to));
        if self.writes.len() > WRITE_LOG {
            let half = self.writes.len() / 2;
            self.forgotten = self.writes[half - 1].0;
            self.writes.drain(..half);
        }
    }

    /// A mutation that may touch anything (delete, truncate, discard).
    pub fn bump_all(&mut self) {
        self.bump(0, u64::MAX);
    }

    /// Did a mutation after epoch `since` touch `[start, end)`?
    pub fn changed(&self, since: u64, start: u64, end: u64) -> bool {
        self.epoch != since
            && (since < self.forgotten
                || self
                    .writes
                    .iter()
                    .rev()
                    .take_while(|w| w.0 > since)
                    .any(|w| w.1 < end && w.2 > start))
    }
}

/// Hashes of a fully read range.
#[derive(Default, Clone)]
pub(crate) struct PartHashes {
    pub blocks: Vec<[u8; 32]>,
    pub whole: [u8; 32],
    /// Hash of the plaintext; equals `whole` when the part is not encrypted.
    pub content: [u8; 32],
    pub read: u64,
}

impl PartHashes {
    pub fn block_bytes(&self) -> Vec<u8> {
        self.blocks.concat()
    }
}

const CHUNK: usize = 64 * 1024;

/// Tracks the current and peak memory held by the copy staging buffer and active upload blocks.
#[derive(Default)]
pub(crate) struct WriteBufferStats {
    staging_bytes: AtomicU64,
    streaming_bytes: AtomicU64,
    peak_bytes: AtomicU64,
    source_read_ns: AtomicU64,
    source_wait_ns: AtomicU64,
    buffer_wait_ns: AtomicU64,
    hash_encrypt_ns: AtomicU64,
    permit_wait_ns: AtomicU64,
    permit_wait_count: AtomicU64,
    permit_wait_max_ns: AtomicU64,
}

impl WriteBufferStats {
    fn add_time(counter: &AtomicU64, time: Duration) {
        counter.fetch_add(
            time.as_nanos().min(u64::MAX as u128) as u64,
            Ordering::Relaxed,
        );
    }

    fn update_peak(&self) {
        let current = self.staging_bytes.load(Ordering::Relaxed)
            + self.streaming_bytes.load(Ordering::Relaxed);
        self.peak_bytes.fetch_max(current, Ordering::Relaxed);
    }

    pub(crate) fn set_staging_bytes(&self, bytes: u64) {
        self.staging_bytes.store(bytes, Ordering::Relaxed);
        self.update_peak();
    }

    fn add_streaming_bytes(&self, bytes: u64) {
        if bytes > 0 {
            self.streaming_bytes.fetch_add(bytes, Ordering::Relaxed);
            self.update_peak();
        }
    }

    fn remove_streaming_bytes(&self, bytes: u64) {
        if bytes > 0 {
            self.streaming_bytes.fetch_sub(bytes, Ordering::Relaxed);
        }
    }

    pub(crate) fn snapshot(&self) -> (u64, u64) {
        (
            self.staging_bytes.load(Ordering::Relaxed)
                + self.streaming_bytes.load(Ordering::Relaxed),
            self.peak_bytes.load(Ordering::Relaxed),
        )
    }

    pub(crate) fn add_source_read(&self, time: Duration) {
        Self::add_time(&self.source_read_ns, time);
    }

    pub(crate) fn add_source_wait(&self, time: Duration) {
        Self::add_time(&self.source_wait_ns, time);
    }

    pub(crate) fn add_buffer_wait(&self, time: Duration) {
        Self::add_time(&self.buffer_wait_ns, time);
    }

    pub(crate) fn add_hash_encrypt(&self, time: Duration) {
        Self::add_time(&self.hash_encrypt_ns, time);
    }

    pub(crate) fn add_permit_wait(&self, time: Duration) {
        Self::add_time(&self.permit_wait_ns, time);
        self.permit_wait_count.fetch_add(1, Ordering::Relaxed);
        self.permit_wait_max_ns.fetch_max(
            time.as_nanos().min(u64::MAX as u128) as u64,
            Ordering::Relaxed,
        );
    }

    pub(crate) fn take_work_timing_nanos(&self) -> (u64, u64, u64, u64, u64, u64, u64) {
        (
            self.source_read_ns.swap(0, Ordering::Relaxed),
            self.source_wait_ns.swap(0, Ordering::Relaxed),
            self.buffer_wait_ns.swap(0, Ordering::Relaxed),
            self.hash_encrypt_ns.swap(0, Ordering::Relaxed),
            self.permit_wait_ns.swap(0, Ordering::Relaxed),
            self.permit_wait_count.swap(0, Ordering::Relaxed),
            self.permit_wait_max_ns.swap(0, Ordering::Relaxed),
        )
    }
}

/// Encrypt every plaintext block of the part before it leaves the reader.
pub(crate) struct CryptCtx {
    pub cipher: Arc<BlockCipher>,
    pub node: u64,
    pub version: u64,
    pub part: u32,
    pub upload_id: UploadId,
}

/// Where the plaintext of a part comes from.
pub(crate) enum Source {
    /// Positional reads of a local file (holes read as zeros).
    File(File),
    /// Bounded RAM staging blocks, with reads of older disk-staged blocks as a fallback.
    Memory(MemoryReader),
    /// Whole blocks produced by another task, in order (parts that live partly on the remote).
    Blocks(tokio::sync::mpsc::Receiver<io::Result<Vec<u8>>>),
}

pub(crate) struct PartReader {
    source: Source,
    pos: u64,
    end: u64,
    block_size: u64,
    // boxed: about 2 KiB each, and a reader travels by value down every layer of an upload
    whole: Box<blake3::Hasher>,
    content: Box<blake3::Hasher>,
    blocks: Vec<[u8; 32]>,
    state: Arc<Mutex<NodeState>>,
    epoch: u64,
    /// Only mutations inside this range of the file abort the stream.
    watch: (u64, u64),
    out: Arc<Mutex<PartHashes>>,
    crypt: Option<CryptCtx>,
    /// The block being handed out (as stored remotely) and how much of it was consumed.
    cur: Vec<u8>,
    cur_pos: usize,
    next_block: u64,
    produced: u64,
    buffer_stats: Option<Arc<WriteBufferStats>>,
    current_buffer_bytes: u64,
    source_wait_started: Option<Instant>,
}

impl PartReader {
    /// Reader over the plaintext `[start, start + len)` of a local file in blocks of
    /// `block_size`, failing once a change of `state` after `epoch` touches the range. With
    /// `crypt`, the stream is the encrypted blocks and the hashes cover the stored (encrypted)
    /// bytes.
    pub fn new(
        file: File,
        start: u64,
        len: u64,
        block_size: u64,
        state: Arc<Mutex<NodeState>>,
        epoch: u64,
        crypt: Option<CryptCtx>,
    ) -> (Self, Arc<Mutex<PartHashes>>) {
        Self::from_source(
            Source::File(file),
            start,
            len,
            block_size,
            state,
            epoch,
            crypt,
        )
    }

    pub fn from_source(
        source: Source,
        start: u64,
        len: u64,
        block_size: u64,
        state: Arc<Mutex<NodeState>>,
        epoch: u64,
        crypt: Option<CryptCtx>,
    ) -> (Self, Arc<Mutex<PartHashes>>) {
        let out = Arc::new(Mutex::new(PartHashes::default()));
        let r = Self {
            source,
            pos: start,
            end: start + len,
            block_size,
            whole: Box::default(),
            content: Box::default(),
            blocks: Vec::new(),
            state,
            epoch,
            watch: (0, u64::MAX),
            out: out.clone(),
            crypt,
            cur: Vec::new(),
            cur_pos: 0,
            next_block: 0,
            produced: 0,
            buffer_stats: None,
            current_buffer_bytes: 0,
            source_wait_started: None,
        };
        (r, out)
    }

    pub(crate) fn with_buffer_stats(mut self, stats: Arc<WriteBufferStats>) -> Self {
        self.buffer_stats = Some(stats);
        self
    }

    fn clear_current_buffer(&mut self) {
        if let Some(stats) = &self.buffer_stats {
            stats.remove_streaming_bytes(self.current_buffer_bytes);
        }
        self.cur = Vec::new();
        self.cur_pos = 0;
        self.current_buffer_bytes = 0;
    }

    /// Abort only for mutations of the part's own range, so that writers working elsewhere in
    /// the file do not restart an upload in progress.
    pub fn watch_range(mut self, start: u64, end: u64) -> Self {
        self.watch = (start, end);
        self
    }

    /// Take the next plaintext block, hash it and make it the current output block.
    fn next_block(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let n = self.block_size.min(self.end - self.pos) as usize;
        let plain = match &mut self.source {
            Source::File(f) => {
                let started = Instant::now();
                let mut buf = vec![0u8; n];
                let result = read_into_zero_filled(f, &mut buf, self.pos);
                if let Some(stats) = &self.buffer_stats {
                    stats.add_source_read(started.elapsed());
                }
                result?;
                buf
            }
            Source::Memory(reader) => {
                let started = Instant::now();
                let result = reader.read_range(self.pos, n);
                if let Some(stats) = &self.buffer_stats {
                    stats.add_source_read(started.elapsed());
                }
                result?
            }
            Source::Blocks(rx) => {
                let block = rx.poll_recv(cx);
                if block.is_pending() {
                    self.source_wait_started.get_or_insert_with(Instant::now);
                    return Poll::Pending;
                }
                if let Some(started) = self.source_wait_started.take()
                    && let Some(stats) = &self.buffer_stats
                {
                    stats.add_source_wait(started.elapsed());
                }
                match block {
                    Poll::Ready(Some(Ok(b))) if b.len() == n => b,
                    Poll::Ready(Some(Ok(_))) => {
                        return Poll::Ready(Err(io::Error::other("block of the wrong size")));
                    }
                    Poll::Ready(Some(Err(e))) => return Poll::Ready(Err(e)),
                    Poll::Ready(None) => {
                        return Poll::Ready(Err(io::ErrorKind::UnexpectedEof.into()));
                    }
                    Poll::Pending => unreachable!(),
                }
            }
        };
        self.pos += n as u64;
        let transformed = Instant::now();
        if self.crypt.is_some() {
            self.content.update(&plain);
        }
        let stored = match &self.crypt {
            Some(c) => {
                let meta = BlockMeta {
                    node: c.node,
                    version: c.version,
                    part: c.part,
                    block: self.next_block,
                };
                c.cipher
                    .seal_for_upload(meta, c.upload_id, &plain)
                    .map_err(io::Error::other)?
            }
            None => plain,
        };
        self.next_block += 1;
        self.blocks.push(*blake3::hash(&stored).as_bytes());
        self.whole.update(&stored);
        self.produced += stored.len() as u64;
        // as it goes, so progress can tell how far into the part the upload is
        self.out.lock().unwrap_or_else(PoisonError::into_inner).read = self.produced;
        self.cur = stored;
        self.current_buffer_bytes = self.cur.capacity() as u64;
        if let Some(stats) = &self.buffer_stats {
            stats.add_streaming_bytes(self.current_buffer_bytes);
        }
        self.cur_pos = 0;
        if self.pos == self.end {
            let mut out = self.out.lock().unwrap_or_else(PoisonError::into_inner);
            out.blocks = std::mem::take(&mut self.blocks);
            out.whole = *self.whole.finalize().as_bytes();
            out.content = match &self.crypt {
                Some(_) => *self.content.finalize().as_bytes(),
                None => out.whole,
            };
        }
        if let Some(stats) = &self.buffer_stats {
            stats.add_hash_encrypt(transformed.elapsed());
        }
        Poll::Ready(Ok(()))
    }

    /// Read everything (from a local file), only to compute the hashes.
    pub fn drain(mut self) -> io::Result<PartHashes> {
        let mut cx = Context::from_waker(std::task::Waker::noop());
        let mut tmp = vec![0u8; CHUNK];
        loop {
            let mut buf = ReadBuf::new(&mut tmp);
            match Pin::new(&mut self).poll_read(&mut cx, &mut buf) {
                Poll::Ready(Ok(())) if buf.filled().is_empty() => break,
                Poll::Ready(Ok(())) => {}
                Poll::Ready(Err(e)) => return Err(e),
                Poll::Pending => return Err(io::Error::other("a local file cannot block")),
            }
        }
        let out = self
            .out
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        Ok(out)
    }
}

impl Drop for PartReader {
    fn drop(&mut self) {
        if let Some(started) = self.source_wait_started.take()
            && let Some(stats) = &self.buffer_stats
        {
            stats.add_source_wait(started.elapsed());
        }
        if let Some(stats) = &self.buffer_stats {
            stats.remove_streaming_bytes(self.current_buffer_bytes);
        }
    }
}

impl AsyncRead for PartReader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = &mut *self;
        if this
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .changed(this.epoch, this.watch.0, this.watch.1)
        {
            return Poll::Ready(Err(io::Error::other("content changed during the upload")));
        }
        if this.cur_pos == this.cur.len() {
            this.clear_current_buffer();
            if this.pos == this.end {
                return Poll::Ready(Ok(())); // end of the part
            }
            match this.next_block(cx) {
                Poll::Ready(Ok(())) => {}
                other => return other,
            }
        }
        let m = buf
            .remaining()
            .min(CHUNK)
            .min(this.cur.len() - this.cur_pos);
        buf.put_slice(&this.cur[this.cur_pos..this.cur_pos + m]);
        this.cur_pos += m;
        Poll::Ready(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt;

    fn file_with(data: &[u8]) -> (tempfile::TempDir, File) {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("f");
        std::fs::write(&p, data).unwrap();
        (dir, File::open(p).unwrap())
    }

    fn state() -> Arc<Mutex<NodeState>> {
        Arc::default()
    }

    #[test]
    fn part_reader_reports_source_and_hash_transform_time() {
        let data = vec![0x5a; 1 << 20];
        let (_dir, file) = file_with(&data);
        let stats = Arc::new(WriteBufferStats::default());
        let (reader, _) = PartReader::new(
            file,
            0,
            data.len() as u64,
            data.len() as u64,
            state(),
            0,
            None,
        );
        reader.with_buffer_stats(stats.clone()).drain().unwrap();

        let timings = stats.take_work_timing_nanos();
        assert!(timings.0 > 0);
        assert!(timings.3 > 0);
    }

    #[test]
    fn permit_wait_metrics_keep_sample_count_and_maximum_for_averaging() {
        let stats = WriteBufferStats::default();
        stats.add_permit_wait(Duration::from_millis(10));
        stats.add_permit_wait(Duration::from_millis(30));
        stats.add_permit_wait(Duration::from_millis(20));

        let (_, _, _, _, total, count, maximum) = stats.take_work_timing_nanos();

        assert_eq!(total, Duration::from_millis(60).as_nanos() as u64);
        assert_eq!(count, 3);
        assert_eq!(maximum, Duration::from_millis(30).as_nanos() as u64);
    }

    #[tokio::test]
    async fn streams_the_range_and_hashes_each_block() {
        let data: Vec<u8> = (0..1000u32).map(|i| (i % 251) as u8).collect();
        let (_d, f) = file_with(&data);
        let (mut r, out) = PartReader::new(f, 100, 600, 256, state(), 0, None);
        let mut got = Vec::new();
        r.read_to_end(&mut got).await.unwrap();
        assert_eq!(got, data[100..700]);
        let h = out.lock().unwrap();
        assert_eq!(h.blocks.len(), 3);
        assert_eq!(h.blocks[0], *blake3::hash(&data[100..356]).as_bytes());
        assert_eq!(h.blocks[2], *blake3::hash(&data[612..700]).as_bytes());
        assert_eq!(h.whole, *blake3::hash(&data[100..700]).as_bytes());
        assert_eq!(h.read, 600);
    }

    #[test]
    fn drain_matches_streaming_and_zero_fills_sparse_tails() {
        let (_d, f) = file_with(b"abc");
        let (r, _) = PartReader::new(f, 0, 10, 4, state(), 0, None);
        let h = r.drain().unwrap();
        assert_eq!(h.whole, *blake3::hash(b"abc\0\0\0\0\0\0\0").as_bytes());
        assert_eq!(h.blocks.len(), 3);
    }

    #[tokio::test]
    async fn aborts_when_the_content_epoch_changes() {
        let (_d, f) = file_with(&[1u8; 600]);
        let st = state();
        let (mut r, _) = PartReader::new(f, 0, 600, 256, st.clone(), 0, None);
        let mut buf = [0u8; 100];
        r.read_exact(&mut buf).await.unwrap();
        st.lock().unwrap().bump_all();
        assert!(r.read_exact(&mut buf).await.is_err());
    }

    #[test]
    fn a_long_copy_does_not_make_a_part_uploaded_meanwhile_look_changed() {
        const MIB: u64 = 1 << 20;
        let mut st = NodeState::default();
        for b in 0..64 {
            st.bump(b * MIB, (b + 1) * MIB);
        }
        // a part of the first 32 MiB goes out; the copy goes on past it (in 1 MiB writes and in
        // 64 KiB ones) far longer than the part takes to upload
        let since = st.epoch;
        for b in 64..2048 {
            st.bump(b * MIB, (b + 1) * MIB);
        }
        for k in 0..32 * 1024 {
            let at = 2048 * MIB + k * (64 << 10);
            st.bump(at, at + (64 << 10));
        }
        assert!(
            !st.changed(since, 0, 32 * MIB),
            "an untouched part looked changed"
        );
        assert!(st.changed(since, 2048 * MIB, 2080 * MIB));
        // a write inside the part after it went out is still seen, however much follows
        st.bump(5 * MIB, 5 * MIB + 10);
        for b in 4096..6000 {
            st.bump(b * MIB, (b + 1) * MIB);
        }
        assert!(st.changed(since, 0, 32 * MIB));
        assert!(!st.changed(since, 6 * MIB, 32 * MIB));
        // once the history of that time is forgotten, the answer is "changed", never "not"
        for b in 6000..20_000 {
            st.bump(b * MIB, (b + 1) * MIB);
        }
        assert!(st.changed(since, 6 * MIB, 32 * MIB));
        let recent = st.epoch;
        st.bump(30_000 * MIB, 30_001 * MIB);
        assert!(!st.changed(recent, 0, 32 * MIB));
    }

    #[test]
    fn writes_in_one_mebibyte_merge_but_stay_exact_for_whole_blocks() {
        const MIB: u64 = 1 << 20;
        let mut st = NodeState::default();
        st.bump(0, 64 << 10);
        let since = st.epoch;
        st.bump(64 << 10, 128 << 10); // same mebibyte: merged with the write before
        assert!(st.changed(since, 0, MIB));
        assert!(!st.changed(since, MIB, 2 * MIB));
        st.bump(MIB, MIB + 1);
        assert!(st.changed(since, MIB, 2 * MIB));
        assert!(!st.changed(st.epoch, 0, u64::MAX));
        // a volume with small blocks merges within a block only
        let mut st = NodeState::with_grain(256);
        st.bump(0, 100);
        let since = st.epoch;
        st.bump(256, 300);
        assert!(!st.changed(since, 0, 256));
        st.bump(300, 400);
        assert!(!st.changed(since, 0, 256));
        assert!(st.changed(since, 256, 512));
    }
}
