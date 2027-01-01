//! The drive's key as it is published and stored once its password is removed.

use super::MasterKey;
use zeroize::Zeroizing;

impl MasterKey {
    /// The key itself. Only for a drive whose password was removed: never for a log or an error.
    pub fn to_clear(&self) -> Vec<u8> {
        self.0.to_vec()
    }

    /// The key [`MasterKey::to_clear`] wrote; `None` for anything else.
    pub fn from_clear(bytes: &[u8]) -> Option<Self> {
        Some(Self(Zeroizing::new(bytes.try_into().ok()?)))
    }
}
