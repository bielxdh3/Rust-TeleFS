//! Setting a new password without the old one: see docs/rust/RECOVERY.md.
//!
//! A recovery envelope is the master key sealed under a key made from the recovery key, or from
//! the recovery key and a half that only one phone has: `version | kind | sealed blob`, bound to
//! the drive's channel. Neither secret is a password, so no slow derivation is needed.

use super::{
    KdfParams, KeyStore, MasterKey, NONCE_LEN, TAG_LEN, open_blob, random, seal_blob, wrap,
};
use crate::error::{CoreError, Result};
use zeroize::{Zeroize, Zeroizing};

const VERSION: u8 = 1;
const KEY_ONLY: u8 = 1;
const KEY_AND_PHONE: u8 = 2;
const ENVELOPE_LEN: usize = 2 + NONCE_LEN + 32 + TAG_LEN;

const PHONE_MASTER: u8 = 1;
const PHONE_HALF: u8 = 2;

/// Digits and letters without I, L, O and U.
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
/// 256 bits, five to a character.
const KEY_CHARS: usize = 52;
const CHECK_CHARS: usize = 4;

type Secret = Zeroizing<[u8; 32]>;

fn fresh() -> Result<Secret> {
    Ok(Zeroizing::new(random::<32>()?))
}

/// BLAKE3 key derivation that leaves no copy of its input in the hasher.
fn derive(context: &str, parts: &[&[u8]]) -> Secret {
    let mut hash = blake3::Hasher::new_derive_key(context);
    for part in parts {
        hash.update(part);
    }
    let mut digest = hash.finalize();
    let out = Zeroizing::new(*digest.as_bytes());
    digest.zeroize();
    hash.zeroize();
    out
}

/// Five bits at a time, most significant first; the last value is padded with zeros.
fn symbols(bytes: &[u8]) -> impl Iterator<Item = u8> + '_ {
    (0..(bytes.len() * 8).div_ceil(5)).map(|i| {
        let bit = i * 5;
        let next = bytes.get(bit / 8 + 1).copied().unwrap_or(0);
        let pair = u16::from(bytes[bit / 8]) << 8 | u16::from(next);
        (pair >> (11 - bit % 8)) as u8 & 31
    })
}

fn check_symbols(key: &[u8; 32]) -> Vec<u8> {
    let digest = derive("telefs recovery key check v1", &[key]);
    symbols(&digest[..]).take(CHECK_CHARS).collect()
}

/// 256 random bits for a person to keep on paper.
pub struct RecoveryKey(Secret);

impl RecoveryKey {
    pub fn new() -> Result<Self> {
        Ok(Self(fresh()?))
    }

    /// Fourteen groups of four characters, the last one a check over the others.
    pub fn text(&self) -> Zeroizing<String> {
        // Room for all of it, so that no shorter copy is left behind.
        let mut text = Zeroizing::new(String::with_capacity(69));
        let all = symbols(&self.0[..]).chain(check_symbols(&self.0));
        for (i, symbol) in all.enumerate() {
            if i > 0 && i % 4 == 0 {
                text.push('-');
            }
            text.push(char::from(ALPHABET[usize::from(symbol)]));
        }
        text
    }

    /// Read what a person typed: any case, with or without the separators, O for 0 and I or L
    /// for 1. A typing mistake is refused here rather than tried as a key.
    pub fn parse(typed: &str) -> Result<Self> {
        let wrong = || CoreError::InvalidName("this is not a recovery key".into());
        let mut read = Zeroizing::new(Vec::with_capacity(KEY_CHARS + CHECK_CHARS));
        for c in typed.chars().filter(|c| !c.is_whitespace() && *c != '-') {
            let c = match c.to_ascii_uppercase() {
                'O' => '0',
                'I' | 'L' => '1',
                c => c,
            };
            let value = ALPHABET.iter().position(|&known| char::from(known) == c);
            let value = value.ok_or_else(wrong)?;
            if read.len() == KEY_CHARS + CHECK_CHARS {
                return Err(wrong());
            }
            read.push(value as u8);
        }
        if read.len() != KEY_CHARS + CHECK_CHARS {
            return Err(wrong());
        }
        let mut key = Zeroizing::new([0u8; 32]);
        for (i, &symbol) in read[..KEY_CHARS].iter().enumerate() {
            for bit in 0..5 {
                if symbol & (16 >> bit) == 0 {
                    continue;
                }
                // The last character has padding after the key's last bit: it must be zero.
                let at = i * 5 + bit;
                *key.get_mut(at / 8).ok_or_else(wrong)? |= 0x80 >> (at % 8);
            }
        }
        if check_symbols(&key) != read[KEY_CHARS..] {
            return Err(wrong());
        }
        Ok(Self(key))
    }
}

/// What one phone adds to the recovery key when both are required.
pub struct PhoneHalf(Secret);

impl PhoneHalf {
    pub fn new() -> Result<Self> {
        Ok(Self(fresh()?))
    }
}

/// What a trusted phone keeps in its secret store: the master key, or only its half.
pub enum PhoneSecret {
    Master(MasterKey),
    Half(PhoneHalf),
}

impl PhoneSecret {
    pub fn to_bytes(&self) -> Zeroizing<Vec<u8>> {
        let (kind, secret) = match self {
            Self::Master(key) => (PHONE_MASTER, &key.0),
            Self::Half(half) => (PHONE_HALF, &half.0),
        };
        let mut out = Zeroizing::new(Vec::with_capacity(33));
        out.push(kind);
        out.extend_from_slice(&secret[..]);
        out
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let unusable = || CoreError::Integrity("unusable phone secret".into());
        let (&kind, rest) = bytes.split_first().ok_or_else(unusable)?;
        let mut secret = Zeroizing::new([0u8; 32]);
        if rest.len() != secret.len() {
            return Err(unusable());
        }
        secret.copy_from_slice(rest);
        match kind {
            PHONE_MASTER => Ok(Self::Master(MasterKey(secret))),
            PHONE_HALF => Ok(Self::Half(PhoneHalf(secret))),
            _ => Err(unusable()),
        }
    }
}

fn bound_to(kind: u8, drive: i64) -> [u8; 10] {
    let mut aad = [VERSION, kind, 0, 0, 0, 0, 0, 0, 0, 0];
    aad[2..].copy_from_slice(&drive.to_le_bytes());
    aad
}

/// With a half, the sealing key needs both secrets: there is nothing either one opens alone.
fn sealing_key(key: &RecoveryKey, half: Option<&PhoneHalf>) -> MasterKey {
    MasterKey(match half {
        None => derive("telefs recovery key v1", &[&key.0[..]]),
        Some(half) => derive(
            "telefs recovery key and phone v1",
            &[&key.0[..], &half.0[..]],
        ),
    })
}

/// Seal `master` for `key`, or for `key` together with `half`.
pub fn seal(
    master: &MasterKey,
    key: &RecoveryKey,
    half: Option<&PhoneHalf>,
    drive: i64,
) -> Result<Vec<u8>> {
    let kind = if half.is_some() {
        KEY_AND_PHONE
    } else {
        KEY_ONLY
    };
    let mut envelope = vec![VERSION, kind];
    let aad = bound_to(kind, drive);
    envelope.extend(seal_blob(&sealing_key(key, half), &aad, &master.0[..])?);
    Ok(envelope)
}

/// Whether this envelope needs the phone's half too.
pub fn needs_phone(envelope: &[u8]) -> Result<bool> {
    match envelope {
        [VERSION, kind @ (KEY_ONLY | KEY_AND_PHONE), ..] if envelope.len() == ENVELOPE_LEN => {
            Ok(*kind == KEY_AND_PHONE)
        }
        _ => Err(CoreError::Integrity("unusable recovery envelope".into())),
    }
}

/// The master key in `envelope`. A half is used only when the envelope needs one.
pub fn open(
    envelope: &[u8],
    key: &RecoveryKey,
    half: Option<&PhoneHalf>,
    drive: i64,
) -> Result<MasterKey> {
    let half = match needs_phone(envelope)? {
        true => Some(half.ok_or(CoreError::KeyUnavailable)?),
        false => None,
    };
    let aad = bound_to(envelope[1], drive);
    let plain = open_blob(&sealing_key(key, half), &aad, &envelope[2..])
        .map(Zeroizing::new)
        .map_err(|_| CoreError::BadPassword)?;
    let mut master = Zeroizing::new([0u8; 32]);
    if plain.len() != master.len() {
        return Err(CoreError::Integrity("wrong key length".into()));
    }
    master.copy_from_slice(&plain);
    Ok(MasterKey(master))
}

/// Wrap `master`, got back without the old password, under a new one.
pub fn set_password(
    store: &dyn KeyStore,
    master: &MasterKey,
    new: &str,
    params: KdfParams,
) -> Result<()> {
    if new.chars().count() < 6 {
        return Err(CoreError::BadPassword);
    }
    store.save(&wrap(master, new, params)?)
}

#[cfg(test)]
mod tests;
