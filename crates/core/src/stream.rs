//! Streaming reader over a range of a cache file. It hashes the data per block (and as a
//! whole) while it flows to the remote, and aborts if the file changed meanwhile.

use crate::crypto::{BlockCipher, BlockMeta};
use crate::fsio::read_into_zero_filled;
use crate::storage::UploadId;
use std::fs::File;
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, ReadBuf};

/// Per-node state shared by writers and the uploader.
#[derive(Default)]
pub(crate) struct NodeState {
    /// Bumped by every content mutation; lets the uploader detect writes during an upload.
    pub epoch: u64,
    /// An upload job in staged/queued/uploading state exists for the current dirty data.
    pub staged: bool,
    /// The dirty cache file has bytes written since its last fsync (mirrors the durable flag).
    pub unsynced: bool,
    /// Recent mutations as `(epoch after it, first byte, end)`, oldest first.
    writes: Vec<(u64, u64, u64)>,
}

/// Most mutations remembered before they collapse into "everything changed".
const WRITE_LOG: usize = 1024;

impl NodeState {
    /// A content mutation of `[from, to)`.
    pub fn bump(&mut self, from: u64, to: u64) {
        self.epoch += 1;
        self.writes.push((self.epoch, from, to));
        if self.writes.len() > WRITE_LOG {
            self.writes.clear();
            self.writes.push((self.epoch, 0, u64::MAX));
        }
    }

    /// A mutation that may touch anything (delete, truncate, discard).
    pub fn bump_all(&mut self) {
        self.bump(0, u64::MAX);
    }

    /// Did a mutation after epoch `since` touch `[start, end)`?
    pub fn changed(&self, since: u64, start: u64, end: u64) -> bool {
        self.epoch != since
            && self
                .writes
                .iter()
                .rev()
                .take_while(|w| w.0 > since)
                .any(|w| w.1 < end && w.2 > start)
    }
}

/// Hashes of a fully read range.
#[derive(Default, Clone)]
pub(crate) struct PartHashes {
    pub blocks: Vec<[u8; 32]>,
    pub whole: [u8; 32],
    pub read: u64,
}

impl PartHashes {
    pub fn block_bytes(&self) -> Vec<u8> {
        self.blocks.concat()
    }
}

const CHUNK: usize = 64 * 1024;

/// Encrypt every plaintext block of the part before it leaves the reader.
pub(crate) struct CryptCtx {
    pub cipher: Arc<BlockCipher>,
    pub node: u64,
    pub version: u64,
    pub part: u32,
    pub upload_id: UploadId,
}

pub(crate) struct PartReader {
    file: File,
    start: u64,
    pos: u64,
    end: u64,
    block_size: u64,
    in_block: u64,
    block: blake3::Hasher,
    whole: blake3::Hasher,
    blocks: Vec<[u8; 32]>,
    state: Arc<Mutex<NodeState>>,
    epoch: u64,
    /// Only mutations inside this range of the file abort the stream.
    watch: (u64, u64),
    out: Arc<Mutex<PartHashes>>,
    crypt: Option<CryptCtx>,
    /// Encrypted block currently being handed out, and how much of it was consumed.
    sealed: Vec<u8>,
    sealed_pos: usize,
    next_block: u64,
    produced: u64,
}

impl PartReader {
    /// Reader over the plaintext `[start, start + len)` in blocks of `block_size`, failing once
    /// `state.epoch` differs from `epoch`. With `crypt`, the stream is the encrypted blocks
    /// and the hashes cover the stored (encrypted) bytes.
    pub fn new(
        file: File,
        start: u64,
        len: u64,
        block_size: u64,
        state: Arc<Mutex<NodeState>>,
        epoch: u64,
        crypt: Option<CryptCtx>,
    ) -> (Self, Arc<Mutex<PartHashes>>) {
        let out = Arc::new(Mutex::new(PartHashes::default()));
        let r = Self {
            file,
            start,
            pos: start,
            end: start + len,
            block_size,
            in_block: 0,
            block: blake3::Hasher::new(),
            whole: blake3::Hasher::new(),
            blocks: Vec::new(),
            state,
            epoch,
            watch: (0, u64::MAX),
            out: out.clone(),
            crypt,
            sealed: Vec::new(),
            sealed_pos: 0,
            next_block: 0,
            produced: 0,
        };
        (r, out)
    }

    /// Abort only for mutations of the part's own range, so that writers working elsewhere in
    /// the file do not restart an upload in progress.
    #[allow(dead_code)] // used by the progressive upload (next commit)
    pub fn watch_range(mut self, start: u64, end: u64) -> Self {
        self.watch = (start, end);
        self
    }

    fn pump(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .changed(self.epoch, self.watch.0, self.watch.1)
        {
            return Err(io::Error::other("content changed during the upload"));
        }
        if self.crypt.is_some() {
            return self.pump_sealed(buf);
        }
        let n = (buf.len() as u64)
            .min(self.end - self.pos)
            .min(self.block_size - self.in_block) as usize;
        if n == 0 {
            return Ok(0);
        }
        read_into_zero_filled(&self.file, &mut buf[..n], self.pos)?;
        self.block.update(&buf[..n]);
        self.whole.update(&buf[..n]);
        self.pos += n as u64;
        self.in_block += n as u64;
        if self.in_block == self.block_size || self.pos == self.end {
            self.blocks.push(*self.block.finalize().as_bytes());
            self.block.reset();
            self.in_block = 0;
        }
        if self.pos == self.end {
            let mut out = self.out.lock().unwrap_or_else(PoisonError::into_inner);
            out.blocks = std::mem::take(&mut self.blocks);
            out.whole = *self.whole.finalize().as_bytes();
            out.read = self.pos - self.start;
        }
        Ok(n)
    }

    fn pump_sealed(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.sealed_pos == self.sealed.len() {
            if self.pos == self.end {
                return Ok(0);
            }
            let n = self.block_size.min(self.end - self.pos) as usize;
            let mut plain = vec![0u8; n];
            read_into_zero_filled(&self.file, &mut plain, self.pos)?;
            self.pos += n as u64;
            let c = self.crypt.as_ref().expect("checked by the caller");
            let meta = BlockMeta {
                node: c.node,
                version: c.version,
                part: c.part,
                block: self.next_block,
            };
            let sealed = c
                .cipher
                .seal_for_upload(meta, c.upload_id, &plain)
                .map_err(io::Error::other)?;
            self.next_block += 1;
            self.blocks.push(*blake3::hash(&sealed).as_bytes());
            self.whole.update(&sealed);
            self.produced += sealed.len() as u64;
            self.sealed = sealed;
            self.sealed_pos = 0;
            if self.pos == self.end {
                let mut out = self.out.lock().unwrap_or_else(PoisonError::into_inner);
                out.blocks = std::mem::take(&mut self.blocks);
                out.whole = *self.whole.finalize().as_bytes();
                out.read = self.produced;
            }
        }
        let m = buf.len().min(self.sealed.len() - self.sealed_pos);
        buf[..m].copy_from_slice(&self.sealed[self.sealed_pos..self.sealed_pos + m]);
        self.sealed_pos += m;
        Ok(m)
    }

    /// Read everything, only to compute the hashes.
    pub fn drain(mut self) -> io::Result<PartHashes> {
        let mut buf = vec![0u8; CHUNK];
        while self.pump(&mut buf)? > 0 {}
        let out = self
            .out
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        Ok(out)
    }
}

impl AsyncRead for PartReader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let n = buf.remaining().min(CHUNK);
        let slice = buf.initialize_unfilled_to(n);
        Poll::Ready(self.pump(slice).map(|n| buf.advance(n)))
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
}
