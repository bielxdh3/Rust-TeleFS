//! Remote catalog snapshots. A snapshot payload is zstd-compressed (and sealed with the volume
//! key when encryption is on), stored as one document in the channel. A small pinned text
//! message, the *head*, points at the latest snapshot and the one before it.
//!
//! Snapshot document (all integers little endian):
//! `"TFSS" | version u8 | flags u8 (bit0 = encrypted) | reserved u16 | plain_len u64 | blake3(plain) [32] | body`
//! New payloads are `"TFSP" | routing_len u32 | routing JSON | catalog DB`; older payloads
//! contain the catalog bytes directly. `body` is zstd(payload), or
//! `seal_blob(key, header, zstd(payload))` when encrypted. The format is independent of any
//! legacy index.

use crate::error::TgError;
use crate::storage::{CAPTION_TAG, SnapshotReadError, TelegramStorage};
use crate::transport::{ChannelRef, ChannelRoute, Message, Transport};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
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
/// The newest head format this build reads and the one it writes.
const HEAD_VERSION: u32 = 2;
/// What the person is told when a later TeleFS saved the drive.
pub const NEWER_DRIVE: &str =
    "This drive was saved by a newer version of TeleFS. Update TeleFS on this device";
const ROUTING_MAGIC: &[u8; 4] = b"TFSP";
const MAX_ROUTING_BYTES: usize = 1 << 20;

#[derive(Debug, thiserror::Error)]
pub enum SnapshotError {
    #[error("not a TeleFS snapshot")]
    BadFormat,
    #[error("{}", NEWER_DRIVE)]
    UnsupportedVersion(u8),
    #[error("the snapshot is encrypted and no key was given")]
    KeyRequired,
    #[error("an unencrypted snapshot cannot be restored for an encrypted volume")]
    PlaintextNotAllowed,
    #[error("the snapshot could not be decrypted (wrong key?)")]
    Decrypt,
    #[error("the snapshot is damaged: {0}")]
    Corrupt(&'static str),
    #[error(
        "encrypted legacy snapshot has unauthenticated routing; restore requires trusted local mappings"
    )]
    UntrustedLegacyRouting,
    #[error("the snapshot document is missing")]
    MissingDocument,
    #[error("the channel holds no snapshot")]
    NoSnapshot,
    #[error("the restored catalog is not usable: {0}")]
    BadCatalog(String),
    #[error("catalog schema {found} is newer than the supported schema {supported}")]
    UnsupportedCatalogSchema { found: u32, supported: u32 },
    #[error(transparent)]
    Storage(#[from] StorageError),
    #[error(transparent)]
    Transport(#[from] TgError),
    #[error("i/o: {0}")]
    Io(#[from] std::io::Error),
    #[error("cancelled")]
    Cancelled,
    #[error("the remote snapshot head changed during publication")]
    HeadChanged,
    #[error("the remote snapshot head changed after this head was pinned")]
    HeadChangedAfterPin,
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
    decode_validated(doc, key).map(|(payload, _)| payload)
}

/// Return the payload and encryption state from the successfully validated document header.
/// Callers making trust decisions must use this value rather than the unauthenticated head JSON.
fn decode_validated(doc: &[u8], key: Option<&MasterKey>) -> Result<(Vec<u8>, bool), SnapshotError> {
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
    let encrypted = head[5] & FLAG_ENCRYPTED != 0;
    let plain_len = u64::from_le_bytes(head[8..16].try_into().expect("8 bytes"));
    let compressed = if encrypted {
        let key = key.ok_or(SnapshotError::KeyRequired)?;
        open_blob(key, head, body).map_err(|_| SnapshotError::Decrypt)?
    } else {
        if key.is_some() {
            return Err(SnapshotError::PlaintextNotAllowed);
        }
        body.to_vec()
    };
    let plain = decompress_bounded(&compressed, plain_len)?;
    if blake3::hash(&plain).as_bytes() != &head[16..] {
        return Err(SnapshotError::Corrupt("content hash mismatch"));
    }
    Ok((plain, encrypted))
}

fn encode_payload(
    catalog: &[u8],
    routing: &RemoteRouting,
    key: Option<&MasterKey>,
) -> Result<Vec<u8>, SnapshotError> {
    let routes = serde_json::to_vec(routing).map_err(|e| TgError::Other(e.to_string()))?;
    if routes.len() > MAX_ROUTING_BYTES {
        return Err(SnapshotError::Corrupt("routing metadata is too large"));
    }
    let route_len = u32::try_from(routes.len())
        .map_err(|_| SnapshotError::Corrupt("routing metadata is too large"))?;
    let mut payload = Vec::with_capacity(8 + routes.len() + catalog.len());
    payload.extend_from_slice(ROUTING_MAGIC);
    payload.extend_from_slice(&route_len.to_le_bytes());
    payload.extend_from_slice(&routes);
    payload.extend_from_slice(catalog);
    encode(&payload, key)
}

fn decode_payload(payload: &[u8]) -> Result<(Vec<u8>, Option<RemoteRouting>), SnapshotError> {
    if !payload.starts_with(ROUTING_MAGIC) {
        return Ok((payload.to_vec(), None));
    }
    if payload.len() < 8 {
        return Err(SnapshotError::Corrupt("truncated routing metadata"));
    }
    let route_len = u32::from_le_bytes(payload[4..8].try_into().expect("four bytes")) as usize;
    if route_len > MAX_ROUTING_BYTES {
        return Err(SnapshotError::Corrupt("routing metadata is too large"));
    }
    let catalog_start = 8usize
        .checked_add(route_len)
        .filter(|end| *end <= payload.len())
        .ok_or(SnapshotError::Corrupt("truncated routing metadata"))?;
    let routing = serde_json::from_slice(&payload[8..catalog_start])
        .map_err(|_| SnapshotError::Corrupt("invalid routing metadata"))?;
    Ok((payload[catalog_start..].to_vec(), Some(routing)))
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

/// Remote storage routes needed to open a catalog on another PC. Known channels include former
/// mappings so old catalog parts remain readable after a folder is unmapped.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteRouting {
    #[serde(default)]
    pub folder_channels: BTreeMap<String, ChannelRoute>,
    #[serde(default)]
    pub known_channels: Vec<ChannelRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Head {
    pub v: u32,
    pub seq: u64,
    pub time: i64,
    pub snapshot: SnapshotRef,
    /// Last sync-log revision represented by the catalog, when the publisher could verify it.
    #[serde(default)]
    pub sync_position: Option<i64>,
    pub encrypted: bool,
    /// The previous head message and snapshot, kept as a fallback.
    pub prev: Option<(i32, SnapshotRef)>,
    #[serde(default)]
    pub routing: RemoteRouting,
    #[serde(default)]
    pub prev_routing: RemoteRouting,
    /// Password-wrapped master key so another device can unlock this volume with the same
    /// password. The blob is authenticated and encrypted independently of the snapshot body.
    #[serde(default)]
    pub key_envelope: Option<Vec<u8>>,
    /// What the person wrote to remember the drive's password by. In the clear, as it is read
    /// before the password is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password_hint: Option<String>,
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

/// A head message's JSON: the [`Head`] and what was added to it since, which an older release
/// drops when it publishes. Beside `Head` rather than in it, so that code building one is as it was.
#[derive(Serialize, Deserialize)]
struct Posted {
    #[serde(flatten)]
    head: Head,
    /// The master key sealed for recovery without the password: `telefs_core::crypto::recovery`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    recovery: Option<Vec<u8>>,
    /// The master key itself: the drive's password was removed. Anyone who can post in the
    /// channel can write this, so a device checks it before believing it: [`crate::open_key`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    open_key: Option<Vec<u8>>,
}

/// A head message, and the recovery envelope it carries.
pub type HeadAndRecovery = ((i32, Head), Option<Vec<u8>>);

/// The format a head message declares, whatever else it holds; `None`: not a head.
fn head_version(text: &str) -> Option<u32> {
    #[derive(Deserialize)]
    struct Declared {
        v: u32,
    }
    let json = text.strip_prefix(HEAD_PREFIX)?;
    serde_json::from_str::<Declared>(json).ok().map(|d| d.v)
}

pub struct SnapshotStore<T> {
    storage: TelegramStorage<T>,
    key: Option<MasterKey>,
    key_envelope: Option<Vec<u8>>,
    password_hint: Option<String>,
    recovery: Option<Vec<u8>>,
    password_removed: bool,
    /// The `open_key` of the newest head read.
    seen_open_key: std::sync::Mutex<Option<Vec<u8>>>,
    sync_position: Option<i64>,
    trusted_legacy_routing: Option<RemoteRouting>,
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
            key_envelope: None,
            password_hint: None,
            recovery: None,
            password_removed: false,
            seen_open_key: Default::default(),
            sync_position: None,
            trusted_legacy_routing: None,
            clock: crate::auth::system_clock(),
        }
    }

    /// Supply routing recovered from trusted local drive configuration for legacy encrypted
    /// snapshots, whose plaintext head routes are not authenticated by the old format.
    pub fn with_trusted_legacy_routing(mut self, routing: RemoteRouting) -> Self {
        self.trusted_legacy_routing = Some(routing);
        self
    }

    pub fn with_key_envelope(mut self, key_envelope: Option<Vec<u8>>) -> Self {
        self.key_envelope = key_envelope;
        self
    }

    /// `None` keeps the hint the current head has; an empty one takes it away.
    pub fn with_password_hint(mut self, password_hint: Option<String>) -> Self {
        self.password_hint = password_hint;
        self
    }

    /// `None` keeps the recovery envelope the current head has; an empty one takes it away.
    pub fn with_recovery(mut self, recovery: Option<Vec<u8>>) -> Self {
        self.recovery = recovery;
        self
    }

    /// Publish this store's key in the clear: the drive's password was removed. A head that
    /// already carries that key keeps it either way.
    pub fn with_password_removed(mut self, password_removed: bool) -> Self {
        self.password_removed = password_removed;
        self
    }

    /// The key the newest head this store last read carries in the clear. Not to be used before
    /// [`crate::open_key::believes`] says so.
    pub fn open_key_seen(&self) -> Option<MasterKey> {
        let seen = self.seen_open_key.lock();
        MasterKey::from_clear(seen.unwrap_or_else(|e| e.into_inner()).as_deref()?)
    }

    /// Whether the list `head` points at is sealed with this store's key.
    pub async fn list_opens(&self, head: &Head) -> Result<bool, SnapshotError> {
        match self.fetch(&head.snapshot).await {
            Ok((_, _, encrypted)) => Ok(encrypted),
            Err(SnapshotError::Decrypt | SnapshotError::PlaintextNotAllowed) => Ok(false),
            Err(error) => Err(error),
        }
    }

    pub fn with_sync_position(mut self, sync_position: Option<i64>) -> Self {
        self.sync_position = sync_position;
        self
    }

    pub fn with_clock(mut self, clock: crate::auth::Clock) -> Self {
        self.clock = clock;
        self
    }

    fn restored_routing(
        &self,
        embedded: Option<RemoteRouting>,
        head_routing: &RemoteRouting,
        document_encrypted: bool,
    ) -> Result<RemoteRouting, SnapshotError> {
        if let Some(routing) = embedded {
            return Ok(routing);
        }
        if !document_encrypted {
            return Ok(head_routing.clone());
        }
        if let Some(local) = self.trusted_legacy_routing.as_ref()
            && (!local.folder_channels.is_empty() || !local.known_channels.is_empty())
        {
            return Ok(local.clone());
        }
        if head_routing.folder_channels.is_empty() && head_routing.known_channels.is_empty() {
            return Ok(RemoteRouting::default());
        }
        Err(SnapshotError::UntrustedLegacyRouting)
    }

    /// The head message the channel currently points at, with its message id. Never an older
    /// list, or none, for a newer one: see [`SnapshotStore::latest_unless_newer`].
    pub async fn latest(&self) -> Result<Option<(i32, Head)>, SnapshotError> {
        self.latest_unless_newer().await
    }

    /// An error when the newest head is in a format newer than this build's. The drive's storage
    /// then sends and deletes nothing, until a look here finds a list this build reads.
    pub async fn latest_unless_newer(&self) -> Result<Option<(i32, Head)>, SnapshotError> {
        Ok((self.latest_posted().await?).map(|(id, posted)| (id, posted.head)))
    }

    /// [`SnapshotStore::latest`], with the recovery envelope that head carries.
    pub async fn latest_with_recovery(&self) -> Result<Option<HeadAndRecovery>, SnapshotError> {
        Ok((self.latest_posted().await?).map(|(id, posted)| ((id, posted.head), posted.recovery)))
    }

    /// Every look at the newest head goes through here, so that none misses a newer format.
    async fn latest_posted(&self) -> Result<Option<(i32, Posted)>, SnapshotError> {
        let pinned = self.pinned().await?;
        match pinned.iter().find_map(|m| head_version(&m.text)) {
            Some(v) if v > HEAD_VERSION => Err(self.refused(v)),
            _ => {
                self.storage.set_newer_list(false);
                let newest = Self::heads_in(pinned)?.into_iter().next();
                let open_key = newest.as_ref().and_then(|(_, p)| p.open_key.clone());
                *self.seen_open_key.lock().unwrap_or_else(|e| e.into_inner()) = open_key;
                Ok(newest)
            }
        }
    }

    fn refused(&self, v: u32) -> SnapshotError {
        self.storage.set_newer_list(true);
        SnapshotError::UnsupportedVersion(u8::try_from(v).unwrap_or(u8::MAX))
    }

    /// Newest first.
    async fn pinned(&self) -> Result<Vec<Message>, SnapshotError> {
        let t = self.storage.transport();
        Ok(t.pinned_messages(self.storage.channel()).await?)
    }

    fn heads_in(pinned: Vec<Message>) -> Result<Vec<(i32, Posted)>, SnapshotError> {
        // Anyone may pin other messages afterwards: take the newest pinned message that is a head.
        let heads: Vec<_> = pinned
            .into_iter()
            .filter_map(|m| {
                let head = m
                    .text
                    .strip_prefix(HEAD_PREFIX)
                    .and_then(|j| serde_json::from_str::<Posted>(j).ok())
                    .filter(|p| p.head.v == 1 || p.head.v == HEAD_VERSION)?;
                Some((m.id, head))
            })
            .collect();
        let mut parents = HashSet::new();
        if heads
            .iter()
            .any(|(_, p)| !parents.insert(p.head.prev.as_ref().map(|(id, _)| *id)))
        {
            return Err(SnapshotError::HeadChanged);
        }
        Ok(heads)
    }

    /// Upload `catalog_db` as the new snapshot and move the head to it. Messages older than
    /// the previous snapshot are deleted afterwards.
    pub async fn publish(&self, catalog_db: &[u8], taken_ms: i64) -> Result<Head, SnapshotError> {
        self.publish_with_routing(catalog_db, taken_ms, RemoteRouting::default())
            .await
    }

    /// Publish a catalog and its remote folder routes as one versioned head.
    pub async fn publish_with_routing(
        &self,
        catalog_db: &[u8],
        taken_ms: i64,
        routing: RemoteRouting,
    ) -> Result<Head, SnapshotError> {
        let current = self.latest_posted().await?;
        self.publish_from_current(catalog_db, taken_ms, routing, current)
            .await
    }

    /// Publish only if the head still has the identity this client last observed. The check is
    /// repeated after the document upload and after pinning to catch concurrent writers.
    pub async fn publish_if_head(
        &self,
        catalog_db: &[u8],
        taken_ms: i64,
        routing: RemoteRouting,
        expected_head_id: Option<i32>,
    ) -> Result<Head, SnapshotError> {
        let current = self.latest_posted().await?;
        if current.as_ref().map(|(id, _)| *id) != expected_head_id {
            return Err(SnapshotError::HeadChanged);
        }
        self.publish_from_current(catalog_db, taken_ms, routing, current)
            .await
    }

    async fn publish_from_current(
        &self,
        catalog_db: &[u8],
        taken_ms: i64,
        routing: RemoteRouting,
        current: Option<(i32, Posted)>,
    ) -> Result<Head, SnapshotError> {
        let doc = encode_payload(catalog_db, &routing, self.key.as_ref())?;
        let (msg, b3) = self
            .storage
            .put_tagged("snapshot", doc.len() as u64, &doc[..])
            .await?;
        let after_upload = self.latest().await?;
        if after_upload.as_ref().map(|(id, _)| *id) != current.as_ref().map(|(id, _)| *id) {
            let _ = self.storage.delete_message(msg.id).await;
            return Err(SnapshotError::HeadChanged);
        }
        // Only ever the key the list is sealed with. What belonged to the password goes with it.
        let carried = current.as_ref().and_then(|(_, p)| p.open_key.as_ref());
        let open_key = (self.key.as_ref().map(MasterKey::to_clear))
            .filter(|key| self.password_removed || carried == Some(key));
        let recovery = (self.recovery.clone())
            .or_else(|| current.as_ref()?.1.recovery.clone())
            .filter(|envelope| self.key.is_some() && !envelope.is_empty() && open_key.is_none());
        // A device that never had the password keeps the envelope, which 1.2 and 2.0 open with.
        let key_envelope = self.key_envelope.clone().or_else(|| {
            open_key.as_ref()?;
            current.as_ref()?.1.head.key_envelope.clone()
        });
        let head = Head {
            v: HEAD_VERSION,
            seq: current.as_ref().map_or(1, |(_, p)| p.head.seq + 1),
            time: (self.clock)(),
            snapshot: SnapshotRef {
                msg: msg.id,
                len: doc.len() as u64,
                b3: hex(&b3),
                taken_ms,
            },
            sync_position: self.sync_position,
            encrypted: self.key.is_some(),
            prev: (current.as_ref()).map(|(id, p)| (*id, p.head.snapshot.clone())),
            routing: if self.key.is_some() {
                RemoteRouting::default()
            } else {
                routing
            },
            prev_routing: current
                .as_ref()
                .map_or_else(RemoteRouting::default, |(_, p)| p.head.routing.clone()),
            key_envelope,
            password_hint: (self.password_hint.clone())
                .or_else(|| current.as_ref()?.1.head.password_hint.clone())
                .filter(|hint| self.key.is_some() && !hint.is_empty() && open_key.is_none()),
        };
        let posted = Posted {
            head,
            recovery,
            open_key,
        };
        let text = format!(
            "{HEAD_PREFIX}{}",
            serde_json::to_string(&posted).map_err(|e| TgError::Other(e.to_string()))?
        );
        let head = posted.head;
        debug_assert!(text.starts_with(CAPTION_TAG));
        let t = self.storage.transport();
        let ch = self.storage.channel();
        let head_msg = t.send_text(ch, &text).await?;
        // A newer list can have arrived meanwhile: nothing is pinned over it.
        self.latest().await?;
        t.pin_message(ch, head_msg.id).await?;
        let pinned = self.pinned().await?;
        let since = current.as_ref().map_or(0, |(id, _)| *id);
        let theirs = pinned.iter().enumerate().find_map(|(at, m)| {
            let v = head_version(&m.text).filter(|v| m.id > since && *v > HEAD_VERSION)?;
            Some((at, v))
        });
        if let Some((at, v)) = theirs {
            // Pinned on top of it, ours is taken back: theirs stays the latest.
            if pinned[..at].iter().any(|m| m.id == head_msg.id) {
                let _ = self.storage.delete_message(head_msg.id).await;
            }
            return Err(self.refused(v));
        }
        let pinned_heads = Self::heads_in(pinned).map_err(|error| match error {
            SnapshotError::HeadChanged => SnapshotError::HeadChangedAfterPin,
            other => other,
        })?;
        let branches_from_current = pinned_heads
            .iter()
            .filter(|(_, candidate)| match current.as_ref().map(|(id, _)| *id) {
                Some(previous) => candidate
                    .head
                    .prev
                    .as_ref()
                    .is_some_and(|(id, _)| *id == previous),
                None => candidate.head.prev.is_none(),
            })
            .count();
        if pinned_heads.first().map(|(id, _)| *id) != Some(head_msg.id)
            || branches_from_current != 1
        {
            return Err(SnapshotError::HeadChangedAfterPin);
        }
        // retire what is now two generations old; failures only leave extra messages behind
        if let Some((old_head, old_snapshot)) = current.and_then(|(_, p)| p.head.prev) {
            let _ = self.storage.delete_message(old_head).await;
            let _ = self.storage.delete_message(old_snapshot.msg).await;
        }
        Ok(head)
    }

    async fn fetch(
        &self,
        s: &SnapshotRef,
    ) -> Result<(Vec<u8>, Option<RemoteRouting>, bool), SnapshotError> {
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
        let (payload, encrypted) = decode_validated(&doc, self.key.as_ref())?;
        let (catalog, routing) = decode_payload(&payload)?;
        Ok((catalog, routing, encrypted))
    }

    /// The catalog database bytes of the latest intact snapshot; falls back to the previous
    /// one when the latest is damaged or permanently unavailable (document deleted or cut
    /// short). Transient failures are reported instead: restoring an older generation while the
    /// newest one is merely unreachable would silently drop recent changes.
    pub async fn restore(&self) -> Result<Vec<u8>, SnapshotError> {
        self.restore_with_routing().await.map(|(bytes, _, _)| bytes)
    }

    /// Restore the catalog, routing, and head identity belonging to the snapshot that succeeded.
    pub async fn restore_with_routing(
        &self,
    ) -> Result<(Vec<u8>, RemoteRouting, i32), SnapshotError> {
        let (head_id, head) = self.latest().await?.ok_or(SnapshotError::NoSnapshot)?;
        match self.fetch(&head.snapshot).await {
            Err(e) if Self::try_previous(&e) => match &head.prev {
                Some((prev_id, prev)) => {
                    let (bytes, embedded, document_encrypted) =
                        self.fetch(prev).await.map_err(|_| e)?;
                    let routing =
                        self.restored_routing(embedded, &head.prev_routing, document_encrypted)?;
                    Ok((bytes, routing, *prev_id))
                }
                None => Err(e),
            },
            Ok((bytes, embedded, document_encrypted)) => {
                let routing = self.restored_routing(embedded, &head.routing, document_encrypted)?;
                Ok((bytes, routing, head_id))
            }
            Err(e) => Err(e),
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
                | SnapshotError::PlaintextNotAllowed
                | SnapshotError::MissingDocument
        )
    }

    /// Restore into `dest` and check it opens read-only as a TeleFS catalog. On any failure
    /// `dest` is removed. Returns the catalog schema version.
    pub async fn restore_to(&self, dest: &Path) -> Result<u32, SnapshotError> {
        self.restore_to_with_routing(dest)
            .await
            .map(|(schema, _, _)| schema)
    }

    /// Restore and return routing metadata from the same intact snapshot.
    pub async fn restore_to_with_routing(
        &self,
        dest: &Path,
    ) -> Result<(u32, RemoteRouting, i32), SnapshotError> {
        let latest = self.latest().await?.ok_or(SnapshotError::NoSnapshot)?;
        self.restore_head_to_with_routing(dest, latest).await
    }

    /// [`SnapshotStore::restore_to_with_routing`] for a head the caller has just read.
    pub async fn restore_head_to_with_routing(
        &self,
        dest: &Path,
        (head_id, head): (i32, Head),
    ) -> Result<(u32, RemoteRouting, i32), SnapshotError> {
        let latest_error = match self.fetch(&head.snapshot).await {
            Ok((bytes, embedded, document_encrypted)) => {
                let routing = self.restored_routing(embedded, &head.routing, document_encrypted)?;
                match Self::write_and_verify(dest, &bytes) {
                    Ok(schema) => {
                        return Ok((schema, routing, head_id));
                    }
                    Err(error) if recoverable_generation_error(&error) => error,
                    Err(error) => return Err(error),
                }
            }
            Err(error) if recoverable_generation_error(&error) => error,
            Err(error) => return Err(error),
        };
        let Some((previous_id, previous)) = &head.prev else {
            return Err(latest_error);
        };
        let (bytes, embedded, document_encrypted) = match self.fetch(previous).await {
            Ok(snapshot) => snapshot,
            Err(_) => return Err(latest_error),
        };
        let routing = self.restored_routing(embedded, &head.prev_routing, document_encrypted)?;
        match Self::write_and_verify(dest, &bytes) {
            Ok(schema) => Ok((schema, routing, *previous_id)),
            Err(_) => Err(latest_error),
        }
    }

    fn write_and_verify(dest: &Path, bytes: &[u8]) -> Result<u32, SnapshotError> {
        telefs_core::write_synced(dest, bytes)?;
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

/// Set the active catalog and its SQLite sidecars aside as `*.before-restore`, then move `staged`
/// in as `catalog.db`. If any step fails, whatever was already moved is put back, so the active
/// catalog stays in use (a missing catalog.db would make the next mount start an empty one).
pub fn install_catalog(root: &std::path::Path, staged: &std::path::Path) -> std::io::Result<()> {
    use std::path::PathBuf;
    fn roll_back(moved: &[(PathBuf, PathBuf)]) {
        for (from, to) in moved.iter().rev() {
            if let Err(e) = std::fs::rename(to, from) {
                tracing::error!(
                    "could not move {} back to {}: {e}",
                    to.display(),
                    from.display()
                );
            }
        }
    }
    let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
    // Nothing to set aside: an empty file must not replace an earlier backup.
    if !telefs_core::volume::try_holds_a_catalog(root)? {
        for ext in ["", "-wal", "-shm"] {
            match std::fs::remove_file(root.join(format!("catalog.db{ext}"))) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
        }
    }
    for ext in ["", "-wal", "-shm"] {
        let from = root.join(format!("catalog.db{ext}"));
        if !from.exists() {
            continue;
        }
        let to = root.join(format!("catalog.db{ext}.before-restore"));
        if let Err(e) = std::fs::rename(&from, &to) {
            roll_back(&moved);
            return Err(e);
        }
        moved.push((from, to));
    }
    if let Err(e) = std::fs::rename(staged, root.join("catalog.db")) {
        roll_back(&moved);
        return Err(e);
    }
    Ok(())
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
    let version = conn
        .query_row("SELECT MAX(version) FROM schema_migrations", [], |r| {
            r.get::<_, u32>(0)
        })
        .map_err(bad)?;
    if version > telefs_core::db::CURRENT_SCHEMA_VERSION {
        return Err(SnapshotError::UnsupportedCatalogSchema {
            found: version,
            supported: telefs_core::db::CURRENT_SCHEMA_VERSION,
        });
    }
    Ok(version)
}

fn recoverable_generation_error(error: &SnapshotError) -> bool {
    matches!(
        error,
        SnapshotError::Corrupt(_)
            | SnapshotError::BadFormat
            | SnapshotError::Decrypt
            | SnapshotError::PlaintextNotAllowed
            | SnapshotError::MissingDocument
            | SnapshotError::BadCatalog(_)
            | SnapshotError::UnsupportedCatalogSchema { .. }
    )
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
