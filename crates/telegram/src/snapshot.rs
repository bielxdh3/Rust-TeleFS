//! Remote catalog snapshots. A snapshot payload contains catalog bytes and folder routes,
//! zstd-compressed (and sealed with the volume key when encryption is on), stored as one document
//! in the channel. A small pinned text message, the *head*, points at the latest snapshot and the
//! one before it.
//!
//! Snapshot document (all integers little endian):
//! `"TFSS" | version u8 | flags u8 (bit0 = encrypted) | reserved u16 | plain_len u64 | blake3(plain) [32] | body`
//! where body = zstd(plain), or `seal_blob(key, header, zstd(plain))` when encrypted. The
//! format is independent of any legacy index.

use crate::error::TgError;
use crate::storage::{CAPTION_TAG, TelegramStorage};
use crate::transport::{ChannelRef, ChannelRoute, Transport};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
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
pub const MAX_ROUTING_ENTRIES: usize = 2_000;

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
    #[error("snapshot routing metadata exceeds the supported entry limit")]
    RoutingTooLarge,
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

/// Build the snapshot document for `plain` payload bytes.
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
}

/// Remote storage routes needed to open a catalog on another PC. Known channels include former
/// mappings so old catalog parts remain readable after a folder is unmapped.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteRouting {
    #[serde(default)]
    pub folder_channels: BTreeMap<String, ChannelRoute>,
    #[serde(default)]
    pub known_channels: Vec<ChannelRef>,
}

impl RemoteRouting {
    fn validate(&self) -> Result<(), SnapshotError> {
        if self.folder_channels.len() > MAX_ROUTING_ENTRIES
            || self.known_channels.len() > MAX_ROUTING_ENTRIES
        {
            Err(SnapshotError::RoutingTooLarge)
        } else {
            Ok(())
        }
    }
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
    /// Legacy routing fields, retained only to read heads written before routing moved into the
    /// encrypted snapshot payload. New heads leave these maps empty.
    #[serde(default)]
    pub routing: RemoteRouting,
    #[serde(default)]
    pub prev_routing: RemoteRouting,
}

#[derive(Serialize, Deserialize)]
struct SnapshotPayload {
    version: u32,
    catalog: Vec<u8>,
    routing: RemoteRouting,
}

fn unpack_payload(
    bytes: Vec<u8>,
    legacy_routing: RemoteRouting,
) -> Result<(Vec<u8>, RemoteRouting), SnapshotError> {
    if let Ok(payload) = serde_json::from_slice::<SnapshotPayload>(&bytes)
        && payload.version == 1
    {
        payload.routing.validate()?;
        return Ok((payload.catalog, payload.routing));
    }
    legacy_routing.validate()?;
    Ok((bytes, legacy_routing))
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
            head.routing.validate().ok()?;
            head.prev_routing.validate().ok()?;
            Some((m.id, head))
        }))
    }

    /// Upload `catalog_db` as the new snapshot and move the head to it. Messages older than
    /// the previous snapshot are deleted afterwards.
    pub async fn publish(&self, catalog_db: &[u8]) -> Result<Head, SnapshotError> {
        self.publish_with_routing(catalog_db, RemoteRouting::default())
            .await
    }

    /// Publish a catalog and its remote folder routes as one versioned head.
    pub async fn publish_with_routing(
        &self,
        catalog_db: &[u8],
        routing: RemoteRouting,
    ) -> Result<Head, SnapshotError> {
        routing.validate()?;
        let payload = SnapshotPayload {
            version: 1,
            catalog: catalog_db.to_vec(),
            routing,
        };
        let payload =
            serde_json::to_vec(&payload).map_err(|error| TgError::Other(error.to_string()))?;
        let doc = encode(&payload, self.key.as_ref())?;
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
            },
            encrypted: self.key.is_some(),
            prev: current.as_ref().map(|(id, h)| (*id, h.snapshot.clone())),
            // New routing metadata lives inside the encoded snapshot payload. Keep this empty
            // for new heads so encrypted-drive folder names and access hashes stay private.
            routing: RemoteRouting::default(),
            prev_routing: RemoteRouting::default(),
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
        let doc = self.storage.read_range(s.msg, 0, s.len).await?;
        if hex(blake3::hash(&doc).as_bytes()) != s.b3 {
            return Err(SnapshotError::Corrupt("document hash mismatch"));
        }
        decode(&doc, self.key.as_ref())
    }

    async fn previous_routing(&self, head: &Head) -> Result<RemoteRouting, SnapshotError> {
        if head.prev_routing != RemoteRouting::default() {
            return Ok(head.prev_routing.clone());
        }
        let Some((previous_head_id, previous_snapshot)) = &head.prev else {
            return Ok(RemoteRouting::default());
        };
        let pinned = self
            .storage
            .transport()
            .pinned_messages(self.storage.channel())
            .await?;
        let Some(previous_head) = pinned.into_iter().find_map(|message| {
            if message.id != *previous_head_id {
                return None;
            }
            let previous = message
                .text
                .strip_prefix(HEAD_PREFIX)
                .and_then(|json| serde_json::from_str::<Head>(json).ok())
                .filter(|previous| previous.v == 1 && previous.snapshot == *previous_snapshot)?;
            Some(previous)
        }) else {
            return Ok(RemoteRouting::default());
        };
        previous_head.routing.validate()?;
        Ok(previous_head.routing)
    }

    /// The catalog database bytes of the latest intact snapshot; falls back to the previous
    /// one when the latest is damaged.
    pub async fn restore(&self) -> Result<Vec<u8>, SnapshotError> {
        self.restore_with_routing().await.map(|(bytes, _)| bytes)
    }

    /// Restore catalog bytes together with the routes belonging to the snapshot that succeeded.
    pub async fn restore_with_routing(&self) -> Result<(Vec<u8>, RemoteRouting), SnapshotError> {
        let (_, head) = self.latest().await?.ok_or(SnapshotError::NoSnapshot)?;
        let latest = self
            .fetch(&head.snapshot)
            .await
            .and_then(|bytes| unpack_payload(bytes, head.routing.clone()));
        match latest {
            Err(
                e @ (SnapshotError::Corrupt(_)
                | SnapshotError::BadFormat
                | SnapshotError::Decrypt
                | SnapshotError::RoutingTooLarge),
            ) => match &head.prev {
                Some((_, prev)) => {
                    let routing = self.previous_routing(&head).await?;
                    self.fetch(prev)
                        .await
                        .and_then(|bytes| unpack_payload(bytes, routing))
                        .map_err(|_| e)
                }
                None => Err(e),
            },
            result => result,
        }
    }

    /// Restore into `dest` and check it opens read-only as a TeleFS catalog. On any failure
    /// `dest` is removed. Returns the catalog schema version.
    pub async fn restore_to(&self, dest: &Path) -> Result<u32, SnapshotError> {
        let bytes = self.restore().await?;
        Self::write_and_verify(dest, &bytes)
    }

    /// Restore and return routing metadata from the same intact snapshot.
    pub async fn restore_to_with_routing(
        &self,
        dest: &Path,
    ) -> Result<(u32, RemoteRouting), SnapshotError> {
        let (bytes, routing) = self.restore_with_routing().await?;
        let schema = Self::write_and_verify(dest, &bytes)?;
        Ok((schema, routing))
    }

    fn write_and_verify(dest: &Path, bytes: &[u8]) -> Result<u32, SnapshotError> {
        std::fs::write(dest, bytes)?;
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
        P: Fn() -> Result<Vec<u8>, String> + Send + Sync + 'static,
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
                Ok(Ok(b)) => self.publish(&b).await,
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

/// Export the volume's catalog to a temporary file inside `tmp_dir` and read it back.
pub fn catalog_bytes<S: telefs_core::storage::RemoteStorage>(
    volume: &telefs_core::volume::Volume<S>,
    tmp_dir: &Path,
) -> Result<Vec<u8>, String> {
    let mut id = [0u8; 8];
    getrandom::fill(&mut id).map_err(|e| e.to_string())?;
    let path = tmp_dir.join(format!("snapshot-{}.db", hex(&id)));
    volume.export_catalog(&path).map_err(|e| e.to_string())?;
    let bytes = std::fs::read(&path).map_err(|e| e.to_string());
    let _ = std::fs::remove_file(&path);
    bytes
}

#[cfg(test)]
mod tests;
