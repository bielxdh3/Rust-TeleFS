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

mod clear;
pub mod recovery;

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
            memory_kib: 64 * 1024,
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

/// Longest hint a drive password may have.
pub const MAX_HINT_CHARS: usize = 100;

/// Whether `hint` may be kept beside `password`'s drive: it is stored in the clear.
pub fn hint_is_safe(password: &str, hint: &str) -> bool {
    if hint.chars().count() > MAX_HINT_CHARS {
        return false;
    }
    let letters = |text: &str| -> String {
        (text.chars().filter(|c| c.is_alphanumeric()))
            .flat_map(char::to_lowercase)
            .collect()
    };
    let (mut word, mut text) = (letters(password), letters(hint));
    // A password that is mostly symbols is compared as typed.
    if word.chars().count() < 4 {
        (word, text) = (password.to_lowercase(), hint.to_lowercase());
    }
    if word.is_empty() {
        return true;
    }
    let backwards: String = word.chars().rev().collect();
    let part = text.chars().count();
    !(text.contains(&word)
        || text.contains(&backwards)
        || part >= 4 && part * 2 >= word.chars().count() && word.contains(&text))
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
mod tests;
