//! Remote catalog snapshots. A snapshot is the catalog database, zstd-compressed (and sealed
//! with the volume key when encryption is on), stored as one document in the channel. A small
//! pinned text message, the *head*, points at the latest snapshot and the one before it.
//!
//! Snapshot document (all integers little endian):
//! `"TFSS" | version u8 | flags u8 (bit0 = encrypted) | reserved u16 | plain_len u64 | blake3(plain) [32] | body`
//! where body = zstd(plain), or `seal_blob(key, header, zstd(plain))` when encrypted. The
//! format is independent of any legacy index.

use crate::error::TgError;
use crate::storage::{CAPTION_TAG, SnapshotReadError, TelegramStorage};
use crate::transport::Transport;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use telefs_core::crypto::{MasterKey, open_blob, seal_blob};
use telefs_core::error::StorageError;
use tokio_util::sync::CancellationToken;

const MAGIC: &[u8; 4] = b"TFSS";
const VERSION: u8 = 1;
const HEADER_LEN: usize = 48;
const FLAG_ENCRYPTED: u8 = 1;
const HEAD_PREFIX: &str = "telefs:1 head ";

#[derive(Debug, thiserror::Error)]
pub enum SnapshotError {
    #[error("not a TeleFS snapshot")]
    BadFormat,
    #[error("snapshot format version {0} is newer than this build understands")]
    UnsupportedVersion(u8),
    #[error("the snapshot is encrypted and no key was given")]
    KeyRequired,
    #[error("the snapshot could not be decrypted (wrong key?)")]
    Decrypt,
    #[error("the snapshot is damaged: {0}")]
    Corrupt(&'static str),
    #[error("the snapshot document is missing")]
    MissingDocument,
    #[error("the channel holds no snapshot")]
    NoSnapshot,
    #[error("the restored catalog is not usable: {0}")]
    BadCatalog(String),
    #[error(transparent)]
    Storage(#[from] StorageError),
    #[error(transparent)]
    Transport(#[from] TgError),
    #[error("i/o: {0}")]
    Io(#[from] std::io::Error),
    #[error("cancelled")]
    Cancelled,
}

fn header(plain_len: u64, plain_hash: &[u8; 32], encrypted: bool) -> [u8; HEADER_LEN] {
    let mut h = [0u8; HEADER_LEN];
    h[..4].copy_from_slice(MAGIC);
    h[4] = VERSION;
    h[5] = if encrypted { FLAG_ENCRYPTED } else { 0 };
    h[8..16].copy_from_slice(&plain_len.to_le_bytes());
    h[16..].copy_from_slice(plain_hash);
    h
}

/// Build the snapshot document for `plain` (the catalog database bytes).
pub fn encode(plain: &[u8], key: Option<&MasterKey>) -> Result<Vec<u8>, SnapshotError> {
    let h = header(
        plain.len() as u64,
        blake3::hash(plain).as_bytes(),
        key.is_some(),
    );
    let compressed = zstd::encode_all(plain, 3)?;
    let body = match key {
        Some(k) => seal_blob(k, &h, &compressed).map_err(|_| SnapshotError::Decrypt)?,
        None => compressed,
    };
    Ok([h.as_slice(), &body].concat())
}

/// Largest catalog a snapshot may claim to hold.
const MAX_PLAIN: u64 = 4 << 30;

/// Decompress `compressed`, never producing more than `expected` bytes (the header is not
/// authenticated in plain snapshots, so its length cannot be trusted to allocate).
pub(crate) fn decompress_bounded(
    compressed: &[u8],
    expected: u64,
) -> Result<Vec<u8>, SnapshotError> {
    use std::io::Read;
    if expected > MAX_PLAIN {
        return Err(SnapshotError::Corrupt("implausible length"));
    }
    let mut out = Vec::new();
    zstd::Decoder::new(compressed)
        .and_then(|d| d.take(expected + 1).read_to_end(&mut out))
        .map_err(|_| SnapshotError::Corrupt("body does not decompress"))?;
    if out.len() as u64 != expected {
        return Err(SnapshotError::Corrupt("length mismatch"));
    }
    Ok(out)
}

/// Verify and unpack a snapshot document.
pub fn decode(doc: &[u8], key: Option<&MasterKey>) -> Result<Vec<u8>, SnapshotError> {
    if doc.len() < HEADER_LEN || &doc[..4] != MAGIC {
        return Err(SnapshotError::BadFormat);
    }
    if doc[4] != VERSION {
        return Err(SnapshotError::UnsupportedVersion(doc[4]));
    }
    if doc[5] & !FLAG_ENCRYPTED != 0 || doc[6..8] != [0, 0] {
        return Err(SnapshotError::BadFormat);
    }
    let (head, body) = doc.split_at(HEADER_LEN);
    let plain_len = u64::from_le_bytes(head[8..16].try_into().expect("8 bytes"));
    let compressed = if head[5] & FLAG_ENCRYPTED != 0 {
        let key = key.ok_or(SnapshotError::KeyRequired)?;
        open_blob(key, head, body).map_err(|_| SnapshotError::Decrypt)?
    } else {
        body.to_vec()
    };
    let plain = decompress_bounded(&compressed, plain_len)?;
    if blake3::hash(&plain).as_bytes() != &head[16..] {
        return Err(SnapshotError::Corrupt("content hash mismatch"));
    }
    Ok(plain)
}

/// Where one snapshot lives.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotRef {
    pub msg: i32,
    pub len: u64,
    /// blake3 of the whole snapshot document.
    pub b3: String,
    /// When the catalog copy inside was taken (ms, from `Volume::export_catalog`). Remote
    /// parts that became obsolete after this moment may still be referenced by it.
    #[serde(default)]
    pub taken_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Head {
    pub v: u32,
    pub seq: u64,
    pub time: i64,
    pub snapshot: SnapshotRef,
    pub encrypted: bool,
    /// The previous head message and snapshot, kept as a fallback.
    pub prev: Option<(i32, SnapshotRef)>,
}

impl Head {
    /// Time to give `Volume::set_snapshot_floor`: the oldest snapshot still retained (this one
    /// and the previous generation). Parts that became obsolete after it must stay on the
    /// remote, or restoring that snapshot would find them gone. Heads written before this
    /// field existed report 0, which protects everything.
    pub fn retention_floor_ms(&self) -> i64 {
        self.prev.as_ref().map_or(self.snapshot.taken_ms, |(_, p)| {
            p.taken_ms.min(self.snapshot.taken_ms)
        })
    }
}

pub struct SnapshotStore<T> {
    storage: TelegramStorage<T>,
    key: Option<MasterKey>,
    clock: crate::auth::Clock,
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

impl<T: Transport> SnapshotStore<T> {
    pub fn new(storage: TelegramStorage<T>, key: Option<MasterKey>) -> Self {
        Self {
            storage,
            key,
            clock: crate::auth::system_clock(),
        }
    }

    pub fn with_clock(mut self, clock: crate::auth::Clock) -> Self {
        self.clock = clock;
        self
    }

    /// The head message the channel currently points at, with its message id.
    pub async fn latest(&self) -> Result<Option<(i32, Head)>, SnapshotError> {
        let t = self.storage.transport();
        // Anyone may pin other messages afterwards: take the newest pinned message that is a head.
        let pinned = t.pinned_messages(self.storage.channel()).await?;
        Ok(pinned.into_iter().find_map(|m| {
            let head = m
                .text
                .strip_prefix(HEAD_PREFIX)
                .and_then(|j| serde_json::from_str::<Head>(j).ok())
                .filter(|h| h.v == 1)?;
            Some((m.id, head))
        }))
    }

    /// Upload `catalog_db` as the new snapshot and move the head to it. Messages older than
    /// the previous snapshot are deleted afterwards.
    /// `taken_ms` is when the catalog copy was made (what `catalog_bytes` returns with it).
    pub async fn publish(&self, catalog_db: &[u8], taken_ms: i64) -> Result<Head, SnapshotError> {
        let doc = encode(catalog_db, self.key.as_ref())?;
        let current = self.latest().await?;
        let (msg, b3) = self
            .storage
            .put_tagged("snapshot", doc.len() as u64, &doc[..])
            .await?;
        let head = Head {
            v: 1,
            seq: current.as_ref().map_or(1, |(_, h)| h.seq + 1),
            time: (self.clock)(),
            snapshot: SnapshotRef {
                msg: msg.id,
                len: doc.len() as u64,
                b3: hex(&b3),
                taken_ms,
            },
            encrypted: self.key.is_some(),
            prev: current.as_ref().map(|(id, h)| (*id, h.snapshot.clone())),
        };
        let text = format!(
            "{HEAD_PREFIX}{}",
            serde_json::to_string(&head).map_err(|e| TgError::Other(e.to_string()))?
        );
        debug_assert!(text.starts_with(CAPTION_TAG));
        let t = self.storage.transport();
        let ch = self.storage.channel();
        let head_msg = t.send_text(ch, &text).await?;
        t.pin_message(ch, head_msg.id).await?;
        // retire what is now two generations old; failures only leave extra messages behind
        if let Some((old_head, old_snapshot)) = current.and_then(|(_, h)| h.prev) {
            let _ = self.storage.delete_message(old_head).await;
            let _ = self.storage.delete_message(old_snapshot.msg).await;
        }
        Ok(head)
    }

    async fn fetch(&self, s: &SnapshotRef) -> Result<Vec<u8>, SnapshotError> {
        let doc = self
            .storage
            .read_snapshot_range(s.msg, 0, s.len)
            .await
            .map_err(|e| match e {
                SnapshotReadError::MissingDocument => SnapshotError::MissingDocument,
                SnapshotReadError::ShortDocument => {
                    SnapshotError::Corrupt("document shorter than snapshot reference")
                }
                SnapshotReadError::Storage(e) => SnapshotError::Storage(e),
            })?;
        if hex(blake3::hash(&doc).as_bytes()) != s.b3 {
            return Err(SnapshotError::Corrupt("document hash mismatch"));
        }
        decode(&doc, self.key.as_ref())
    }

    /// The catalog database bytes of the latest intact snapshot; falls back to the previous
    /// one when the latest is damaged or permanently unavailable (document deleted or cut
    /// short). Transient failures are reported instead: restoring an older generation while the
    /// newest one is merely unreachable would silently drop recent changes.
    pub async fn restore(&self) -> Result<Vec<u8>, SnapshotError> {
        let (_, head) = self.latest().await?.ok_or(SnapshotError::NoSnapshot)?;
        match self.fetch(&head.snapshot).await {
            Err(e) if Self::try_previous(&e) => match &head.prev {
                Some((_, prev)) => self.fetch(prev).await.map_err(|_| e),
                None => Err(e),
            },
            other => other,
        }
    }

    /// Whether a failure to read the latest snapshot means that copy is unusable for good, so
    /// the previous generation should be tried. The previous copy is still verified by hash.
    fn try_previous(e: &SnapshotError) -> bool {
        matches!(
            e,
            SnapshotError::Corrupt(_)
                | SnapshotError::BadFormat
                | SnapshotError::Decrypt
                | SnapshotError::MissingDocument
        )
    }

    /// Restore into `dest` and check it opens read-only as a TeleFS catalog. On any failure
    /// `dest` is removed. Returns the catalog schema version.
    pub async fn restore_to(&self, dest: &Path) -> Result<u32, SnapshotError> {
        let bytes = self.restore().await?;
        std::fs::write(dest, &bytes)?;
        match verify_catalog(dest) {
            Ok(v) => Ok(v),
            Err(e) => {
                let _ = std::fs::remove_file(dest);
                Err(e)
            }
        }
    }

    /// Publish a snapshot every `every` until cancelled. `produce` returns the catalog bytes
    /// (it may block: it runs on the blocking pool); `report` receives each outcome.
    pub async fn run_periodic<P, R>(
        &self,
        every: Duration,
        cancel: &CancellationToken,
        produce: P,
        report: R,
    ) where
        P: Fn() -> Result<(Vec<u8>, i64), String> + Send + Sync + 'static,
        R: Fn(Result<Head, SnapshotError>),
    {
        let produce = Arc::new(produce);
        loop {
            tokio::select! {
                biased;
                () = cancel.cancelled() => return,
                () = tokio::time::sleep(every) => {}
            }
            let p = produce.clone();
            let bytes = tokio::task::spawn_blocking(move || p()).await;
            let result = match bytes {
                Ok(Ok((b, taken))) => self.publish(&b, taken).await,
                Ok(Err(e)) => Err(SnapshotError::BadCatalog(e)),
                Err(_) => Err(SnapshotError::Cancelled),
            };
            report(result);
        }
    }
}

/// Open the file read-only and return its schema version (the newest `schema_migrations` row).
pub fn verify_catalog(path: &Path) -> Result<u32, SnapshotError> {
    let bad = |e: rusqlite::Error| SnapshotError::BadCatalog(e.to_string());
    let conn =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(bad)?;
    let check: String = conn
        .query_row("PRAGMA quick_check", [], |r| r.get(0))
        .map_err(bad)?;
    if check != "ok" {
        return Err(SnapshotError::BadCatalog(check));
    }
    conn.query_row("SELECT MAX(version) FROM schema_migrations", [], |r| {
        r.get::<_, u32>(0)
    })
    .map_err(bad)
}

/// Export the volume's catalog to a temporary file inside `tmp_dir` and read it back, with the
/// time (ms) the copy was taken.
pub fn catalog_bytes<S: telefs_core::storage::RemoteStorage>(
    volume: &telefs_core::volume::Volume<S>,
    tmp_dir: &Path,
) -> Result<(Vec<u8>, i64), String> {
    let mut id = [0u8; 8];
    getrandom::fill(&mut id).map_err(|e| e.to_string())?;
    let path = tmp_dir.join(format!("snapshot-{}.db", hex(&id)));
    let taken_ms = volume.export_catalog(&path).map_err(|e| e.to_string())?;
    let bytes = std::fs::read(&path).map_err(|e| e.to_string());
    let _ = std::fs::remove_file(&path);
    bytes.map(|b| (b, taken_ms))
}

#[cfg(test)]
mod tests;
