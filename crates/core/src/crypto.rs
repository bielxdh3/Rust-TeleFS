//! Optional authenticated encryption of stored blocks and password wrapping of the master key.
//!
//! Every stored block is `nonce(24) || XChaCha20-Poly1305(ciphertext) || tag(16)`. Upload
//! nonces are derived from a random, durable publication identity and the block's position, so
//! retries reproduce the same ciphertext without reusing a nonce for changed content. AAD
//! (node id, version, part index, block index) prevents moving blocks undetected. The random
//! 256-bit master key is wrapped with a key derived from the password by Argon2id; changing the
//! password re-wraps the key only.

use crate::error::{CoreError, Result};
use crate::storage::UploadId;
use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use std::sync::{Mutex, PoisonError};
use zeroize::Zeroizing;

const NONCE_LEN: usize = 24;
const TAG_LEN: usize = 16;
/// Bytes encryption adds to every stored block.
pub const BLOCK_OVERHEAD: u64 = (NONCE_LEN + TAG_LEN) as u64;

const BLOB_VERSION: u8 = 1;
const KDF_ARGON2ID: u8 = 1;
const SALT_LEN: usize = 16;
const HEADER_LEN: usize = 2 + 12 + SALT_LEN;
const BLOB_LEN: usize = HEADER_LEN + NONCE_LEN + 32 + TAG_LEN;

fn random<const N: usize>() -> Result<[u8; N]> {
    let mut b = [0u8; N];
    getrandom::fill(&mut b).map_err(|e| CoreError::Io(std::io::Error::other(e.to_string())))?;
    Ok(b)
}

/// Argon2id cost. The defaults follow the usual interactive recommendation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KdfParams {
    pub memory_kib: u32,
    pub iterations: u32,
    pub parallelism: u32,
}

impl Default for KdfParams {
    fn default() -> Self {
        Self {
            memory_kib: 19 * 1024,
            iterations: 2,
            parallelism: 1,
        }
    }
}

/// The random 256-bit key that encrypts file blocks.
#[derive(Clone)]
pub struct MasterKey(Zeroizing<[u8; 32]>);

impl PartialEq for MasterKey {
    fn eq(&self, other: &Self) -> bool {
        self.0
            .iter()
            .zip(other.0.iter())
            .fold(0, |acc, (a, b)| acc | (a ^ b))
            == 0
    }
}

impl std::fmt::Debug for MasterKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MasterKey(..)")
    }
}

/// Where the password-wrapped master key lives. A DPAPI-backed store can implement this
/// in another crate; it only ever sees the already wrapped blob.
pub trait KeyStore: Send + Sync {
    fn load(&self) -> Result<Option<Vec<u8>>>;
    fn save(&self, blob: &[u8]) -> Result<()>;
}

#[derive(Default)]
pub struct MemoryKeyStore {
    blob: Mutex<Option<Vec<u8>>>,
}

impl MemoryKeyStore {
    pub fn new() -> Self {
        Self::default()
    }
}

impl KeyStore for MemoryKeyStore {
    fn load(&self) -> Result<Option<Vec<u8>>> {
        Ok(self
            .blob
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone())
    }

    fn save(&self, blob: &[u8]) -> Result<()> {
        *self.blob.lock().unwrap_or_else(PoisonError::into_inner) = Some(blob.to_vec());
        Ok(())
    }
}

/// Highest Argon2id cost a key blob may ask for. Both sides apply it: a damaged or hostile
/// blob cannot make unlocking allocate or spin without bound, and a blob is never saved
/// with parameters its own reader would refuse.
const MAX_MEMORY_KIB: u32 = 1 << 20;
const MAX_ITERATIONS: u32 = 32;
const MAX_PARALLELISM: u32 = 16;

fn check_cost(p: KdfParams) -> Result<()> {
    if p.memory_kib > MAX_MEMORY_KIB
        || p.iterations > MAX_ITERATIONS
        || p.parallelism > MAX_PARALLELISM
    {
        return Err(CoreError::Integrity(format!(
            "key derivation cost above the supported limits \
             ({MAX_MEMORY_KIB} KiB, {MAX_ITERATIONS} iterations, {MAX_PARALLELISM} lanes)"
        )));
    }
    Ok(())
}

fn derive(password: &str, salt: &[u8], p: KdfParams) -> Result<Zeroizing<[u8; 32]>> {
    let params = Params::new(p.memory_kib, p.iterations, p.parallelism, Some(32))
        .map_err(|e| CoreError::Integrity(format!("invalid key derivation parameters: {e}")))?;
    let mut out = Zeroizing::new([0u8; 32]);
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(password.as_bytes(), salt, out.as_mut())
        .map_err(|e| CoreError::Integrity(format!("key derivation failed: {e}")))?;
    Ok(out)
}

/// Wrap `key` under `password` into a versioned blob.
fn wrap(key: &MasterKey, password: &str, p: KdfParams) -> Result<Vec<u8>> {
    check_cost(p)?;
    let salt = random::<SALT_LEN>()?;
    let mut blob = vec![BLOB_VERSION, KDF_ARGON2ID];
    for v in [p.memory_kib, p.iterations, p.parallelism] {
        blob.extend_from_slice(&v.to_le_bytes());
    }
    blob.extend_from_slice(&salt);
    let nonce = random::<NONCE_LEN>()?;
    let wrap_key = derive(password, &salt, p)?;
    let sealed = XChaCha20Poly1305::new(wrap_key.as_ref().into())
        .encrypt(
            XNonce::from_slice(&nonce),
            Payload {
                msg: key.0.as_ref(),
                aad: &blob,
            },
        )
        .map_err(|_| CoreError::Integrity("key wrapping failed".into()))?;
    blob.extend_from_slice(&nonce);
    blob.extend_from_slice(&sealed);
    Ok(blob)
}

fn unwrap_key(blob: &[u8], password: &str) -> Result<MasterKey> {
    let bad = |m: &str| CoreError::Integrity(format!("unusable key blob: {m}"));
    if blob.len() != BLOB_LEN || blob[0] != BLOB_VERSION || blob[1] != KDF_ARGON2ID {
        return Err(bad("unknown format or version"));
    }
    let word = |i: usize| u32::from_le_bytes(blob[2 + 4 * i..6 + 4 * i].try_into().unwrap());
    let p = KdfParams {
        memory_kib: word(0),
        iterations: word(1),
        parallelism: word(2),
    };
    check_cost(p).map_err(|_| bad("implausible key derivation cost"))?;
    let wrap_key = derive(password, &blob[14..HEADER_LEN], p)?;
    let (header, rest) = blob.split_at(HEADER_LEN);
    let (nonce, sealed) = rest.split_at(NONCE_LEN);
    let plain = XChaCha20Poly1305::new(wrap_key.as_ref().into())
        .decrypt(
            XNonce::from_slice(nonce),
            Payload {
                msg: sealed,
                aad: header,
            },
        )
        .map_err(|_| CoreError::BadPassword)?;
    let key: [u8; 32] = plain
        .as_slice()
        .try_into()
        .map_err(|_| bad("wrong key length"))?;
    Ok(MasterKey(Zeroizing::new(key)))
}

/// Generate a new master key and store it wrapped under `password`.
pub fn create_key(store: &dyn KeyStore, password: &str, params: KdfParams) -> Result<MasterKey> {
    if password.chars().count() < 6 {
        return Err(CoreError::BadPassword);
    }
    if store.load()?.is_some() {
        return Err(CoreError::AlreadyExists);
    }
    let key = MasterKey(Zeroizing::new(random::<32>()?));
    store.save(&wrap(&key, password, params)?)?;
    Ok(key)
}

pub fn unlock_key(store: &dyn KeyStore, password: &str) -> Result<MasterKey> {
    let blob = store.load()?.ok_or(CoreError::NotFound)?;
    unwrap_key(&blob, password)
}

/// Re-wrap the same master key under a new password; stored data is untouched.
pub fn change_password(
    store: &dyn KeyStore,
    old: &str,
    new: &str,
    params: KdfParams,
) -> Result<()> {
    if new.chars().count() < 6 {
        return Err(CoreError::BadPassword);
    }
    let key = unlock_key(store, old)?;
    store.save(&wrap(&key, new, params)?)
}

/// Encrypt a standalone blob (e.g. a catalog snapshot) with caller-chosen authenticated data:
/// `nonce(24) || ciphertext || tag(16)`, random nonce.
pub fn seal_blob(key: &MasterKey, aad: &[u8], plain: &[u8]) -> Result<Vec<u8>> {
    BlockCipher::new(key).seal_with(aad, plain)
}

/// Inverse of [`seal_blob`]; fails with `Integrity` on a wrong key, wrong `aad` or tampering.
pub fn open_blob(key: &MasterKey, aad: &[u8], stored: &[u8]) -> Result<Vec<u8>> {
    BlockCipher::new(key).open_with(aad, stored)
}

/// Position of a block; part of the authenticated data.
#[derive(Clone, Copy)]
pub(crate) struct BlockMeta {
    pub node: u64,
    pub version: u64,
    pub part: u32,
    pub block: u64,
}

impl BlockMeta {
    fn aad(&self) -> [u8; 28] {
        let mut a = [0u8; 28];
        a[..8].copy_from_slice(&self.node.to_le_bytes());
        a[8..16].copy_from_slice(&self.version.to_le_bytes());
        a[16..20].copy_from_slice(&self.part.to_le_bytes());
        a[20..].copy_from_slice(&self.block.to_le_bytes());
        a
    }
}

pub(crate) struct BlockCipher(XChaCha20Poly1305);

impl BlockCipher {
    pub fn new(key: &MasterKey) -> Self {
        Self(XChaCha20Poly1305::new(key.0.as_ref().into()))
    }

    #[cfg(test)]
    pub fn seal(&self, meta: BlockMeta, plain: &[u8]) -> Result<Vec<u8>> {
        self.seal_with(&meta.aad(), plain)
    }

    /// Seal a block with a nonce derived from its durable publication identity. Retrying the
    /// same dirty generation reproduces identical stored bytes; each content mutation gets a
    /// new random upload identity before its cache bytes change.
    pub fn seal_for_upload(
        &self,
        meta: BlockMeta,
        upload_id: UploadId,
        plain: &[u8],
    ) -> Result<Vec<u8>> {
        let mut hash = blake3::Hasher::new_derive_key("telefs encrypted upload nonce v1");
        hash.update(upload_id.as_bytes());
        hash.update(&meta.aad());
        let digest = hash.finalize();
        let nonce: [u8; NONCE_LEN] = digest.as_bytes()[..NONCE_LEN]
            .try_into()
            .expect("fixed digest length");
        self.seal_with_nonce(&meta.aad(), &nonce, plain)
    }

    pub fn open(&self, meta: BlockMeta, stored: &[u8]) -> Result<Vec<u8>> {
        self.open_with(&meta.aad(), stored)
    }

    fn seal_with(&self, aad: &[u8], plain: &[u8]) -> Result<Vec<u8>> {
        let nonce = random::<NONCE_LEN>()?;
        self.seal_with_nonce(aad, &nonce, plain)
    }

    fn seal_with_nonce(
        &self,
        aad: &[u8],
        nonce: &[u8; NONCE_LEN],
        plain: &[u8],
    ) -> Result<Vec<u8>> {
        let sealed = self
            .0
            .encrypt(XNonce::from_slice(nonce), Payload { msg: plain, aad })
            .map_err(|_| CoreError::Integrity("block encryption failed".into()))?;
        let mut out = Vec::with_capacity(NONCE_LEN + sealed.len());
        out.extend_from_slice(nonce);
        out.extend_from_slice(&sealed);
        Ok(out)
    }

    fn open_with(&self, aad: &[u8], stored: &[u8]) -> Result<Vec<u8>> {
        if stored.len() < NONCE_LEN + TAG_LEN {
            return Err(CoreError::Integrity("stored block is too short".into()));
        }
        let (nonce, sealed) = stored.split_at(NONCE_LEN);
        self.0
            .decrypt(XNonce::from_slice(nonce), Payload { msg: sealed, aad })
            .map_err(|_| CoreError::Integrity("block failed authentication".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHEAP: KdfParams = KdfParams {
        memory_kib: 8,
        iterations: 1,
        parallelism: 1,
    };

    #[test]
    fn key_roundtrip_wrong_password_and_password_change() {
        let store = MemoryKeyStore::new();
        let key = create_key(&store, "password", CHEAP).unwrap();
        assert_eq!(unlock_key(&store, "password").unwrap(), key);
        assert!(matches!(
            unlock_key(&store, "nope"),
            Err(CoreError::BadPassword)
        ));
        let before = store.load().unwrap().unwrap();
        change_password(&store, "password", "password2", CHEAP).unwrap();
        assert_ne!(store.load().unwrap().unwrap(), before);
        assert_eq!(
            unlock_key(&store, "password2").unwrap(),
            key,
            "same master key"
        );
        assert!(matches!(
            unlock_key(&store, "password"),
            Err(CoreError::BadPassword)
        ));
        assert!(matches!(
            change_password(&store, "password2", "x", CHEAP),
            Err(CoreError::BadPassword)
        ));
        assert!(matches!(
            create_key(&store, "password", CHEAP),
            Err(CoreError::AlreadyExists)
        ));
    }

    #[test]
    fn empty_passwords_are_refused_when_creating_or_changing() {
        let store = MemoryKeyStore::new();
        assert!(matches!(
            create_key(&store, "", CHEAP),
            Err(CoreError::BadPassword)
        ));
        assert_eq!(store.load().unwrap(), None);
        create_key(&store, "password", CHEAP).unwrap();
        assert!(matches!(
            change_password(&store, "password", "", CHEAP),
            Err(CoreError::BadPassword)
        ));
        unlock_key(&store, "password").unwrap();
    }

    #[test]
    fn passwords_shorter_than_six_are_rejected_without_replacing_the_key() {
        let store = MemoryKeyStore::new();
        assert!(matches!(
            create_key(&store, "abcde", CHEAP),
            Err(CoreError::BadPassword)
        ));
        assert_eq!(store.load().unwrap(), None);

        let key = create_key(&store, "abcdef", CHEAP).unwrap();
        assert!(matches!(
            change_password(&store, "abcdef", "abcde", CHEAP),
            Err(CoreError::BadPassword)
        ));
        assert_eq!(unlock_key(&store, "abcdef").unwrap(), key);
        change_password(&store, "abcdef", "ghijkl", CHEAP).unwrap();
        assert_eq!(unlock_key(&store, "ghijkl").unwrap(), key);
    }

    #[test]
    fn a_key_is_never_saved_with_a_cost_the_reader_refuses() {
        // valid Argon2 parameters, but above the limits unwrap_key enforces
        let too_parallel = KdfParams {
            memory_kib: 8 * 17,
            iterations: 1,
            parallelism: 17,
        };
        let too_slow = KdfParams {
            iterations: 33,
            ..CHEAP
        };
        let store = MemoryKeyStore::new();
        assert!(matches!(
            create_key(&store, "password", too_parallel),
            Err(CoreError::Integrity(_))
        ));
        assert_eq!(store.load().unwrap(), None, "nothing was saved");

        let key = create_key(&store, "password", CHEAP).unwrap();
        let before = store.load().unwrap();
        for bad in [too_parallel, too_slow] {
            assert!(matches!(
                change_password(&store, "password", "newpass", bad),
                Err(CoreError::Integrity(_))
            ));
        }
        assert_eq!(store.load().unwrap(), before, "the working blob was kept");
        assert_eq!(unlock_key(&store, "password").unwrap(), key);
    }

    #[test]
    fn the_default_kdf_cost_works_end_to_end() {
        let store = MemoryKeyStore::new();
        let key = create_key(&store, "correct horse", KdfParams::default()).unwrap();
        assert_eq!(unlock_key(&store, "correct horse").unwrap(), key);
        assert!(matches!(
            unlock_key(&store, "wrong"),
            Err(CoreError::BadPassword)
        ));
    }

    #[test]
    fn damaged_or_unknown_blobs_are_refused() {
        let store = MemoryKeyStore::new();
        create_key(&store, "password", CHEAP).unwrap();
        let blob = store.load().unwrap().unwrap();
        for i in [0usize, 1, 5, 20, 50, blob.len() - 1] {
            let mut bad = blob.clone();
            bad[i] ^= 1;
            assert!(unwrap_key(&bad, "password").is_err(), "byte {i}");
        }
        assert!(unwrap_key(&blob[..blob.len() - 1], "password").is_err());
        let mut huge = blob.clone();
        huge[2..6].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(matches!(
            unwrap_key(&huge, "password"),
            Err(CoreError::Integrity(_))
        ));
        assert!(matches!(
            unlock_key(&MemoryKeyStore::new(), "password"),
            Err(CoreError::NotFound)
        ));
    }

    fn cipher() -> BlockCipher {
        BlockCipher::new(&MasterKey(Zeroizing::new([7u8; 32])))
    }

    const META: BlockMeta = BlockMeta {
        node: 5,
        version: 2,
        part: 1,
        block: 9,
    };

    #[test]
    fn random_block_seals_use_unique_nonces_and_fixed_overhead() {
        let c = cipher();
        let a = c.seal(META, b"hello").unwrap();
        let b = c.seal(META, b"hello").unwrap();
        assert_eq!(a.len() as u64, 5 + BLOCK_OVERHEAD);
        assert_ne!(a, b, "random nonce per block");
        assert_eq!(c.open(META, &a).unwrap(), b"hello");
        assert_eq!(c.open(META, &c.seal(META, b"").unwrap()).unwrap(), b"");
    }

    #[test]
    fn encrypted_upload_retries_reproduce_bytes_only_for_the_same_publication() {
        let c = cipher();
        let first = UploadId::new_random().unwrap();
        let next = UploadId::new_random().unwrap();
        let a = c.seal_for_upload(META, first, b"hello").unwrap();
        let retry = c.seal_for_upload(META, first, b"hello").unwrap();
        let changed = c.seal_for_upload(META, next, b"hello").unwrap();
        assert_eq!(a, retry);
        assert_ne!(a, changed);
        assert_eq!(c.open(META, &a).unwrap(), b"hello");
    }

    #[test]
    fn standalone_blobs_are_bound_to_their_aad_and_key() {
        let key = MasterKey(Zeroizing::new([7u8; 32]));
        let sealed = seal_blob(&key, b"header", b"snapshot bytes").unwrap();
        assert_eq!(
            open_blob(&key, b"header", &sealed).unwrap(),
            b"snapshot bytes"
        );
        assert!(open_blob(&key, b"other", &sealed).is_err());
        assert!(open_blob(&MasterKey(Zeroizing::new([8u8; 32])), b"header", &sealed).is_err());
        let mut bad = sealed.clone();
        bad[30] ^= 1;
        assert!(open_blob(&key, b"header", &bad).is_err());
    }

    #[test]
    fn blocks_are_bound_to_their_position_and_integrity_protected() {
        let c = cipher();
        let sealed = c.seal(META, b"payload").unwrap();
        for other in [
            BlockMeta { node: 6, ..META },
            BlockMeta { version: 3, ..META },
            BlockMeta { part: 2, ..META },
            BlockMeta { block: 10, ..META },
        ] {
            assert!(c.open(other, &sealed).is_err());
        }
        for i in [0, 30, sealed.len() - 1] {
            let mut bad = sealed.clone();
            bad[i] ^= 1;
            assert!(c.open(META, &bad).is_err());
        }
        assert!(c.open(META, &sealed[..10]).is_err());
    }
}
