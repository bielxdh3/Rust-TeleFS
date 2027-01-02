//! Secret storage seam. The agent plugs in DPAPI (Windows); tests use memory.
//! Secrets (session bytes, the user's api_id/api_hash) never go to logs or arguments.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

#[derive(Debug, thiserror::Error)]
pub enum SecretError {
    #[error("secret store i/o: {0}")]
    Io(String),
    #[error("secret could not be decrypted (different user or entropy?)")]
    Decrypt,
    #[error("stored secret is damaged: {0}")]
    Format(String),
}

pub const KEY_SESSION: &str = "session";
pub const KEY_API_CREDS: &str = "api-creds";

pub trait SecretStore: Send + Sync {
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, SecretError>;
    fn put(&self, key: &str, value: &[u8]) -> Result<(), SecretError>;
    fn remove(&self, key: &str) -> Result<(), SecretError>;
}

#[derive(Default)]
pub struct MemorySecretStore(Mutex<HashMap<String, Vec<u8>>>);

impl MemorySecretStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn keys(&self) -> Vec<String> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .keys()
            .cloned()
            .collect()
    }
}

impl SecretStore for MemorySecretStore {
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, SecretError> {
        Ok(self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(key)
            .cloned())
    }

    fn put(&self, key: &str, value: &[u8]) -> Result<(), SecretError> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key.into(), value.to_vec());
        Ok(())
    }

    fn remove(&self, key: &str) -> Result<(), SecretError> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(key);
        Ok(())
    }
}

/// The user's own Telegram application credentials (my.telegram.org).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiCreds {
    pub api_id: i32,
    pub api_hash: String,
}

impl std::fmt::Debug for ApiCreds {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApiCreds")
            .field("api_id", &self.api_id)
            .field("api_hash", &"<redacted>")
            .finish()
    }
}

impl ApiCreds {
    fn validate(&self) -> Result<(), SecretError> {
        if self.api_id < 100 || self.api_id.to_string().len() > 12 {
            return Err(SecretError::Format(
                "api_id must contain 3 to 12 digits".into(),
            ));
        }
        if self.api_hash.len() != 32 || !self.api_hash.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(SecretError::Format(
                "api_hash must contain 32 hexadecimal characters".into(),
            ));
        }
        Ok(())
    }

    pub fn save(&self, store: &dyn SecretStore) -> Result<(), SecretError> {
        self.validate()?;
        store.put(
            KEY_API_CREDS,
            &serde_json::to_vec(self).map_err(|e| SecretError::Format(e.to_string()))?,
        )
    }

    /// The api_id/api_hash built into this binary by the release build
    /// (`TELEFS_API_ID` / `TELEFS_API_HASH` at compile time), if any.
    pub fn built_in() -> Option<Self> {
        Self::from_build_values(option_env!("TELEFS_API_ID"), option_env!("TELEFS_API_HASH"))
    }

    /// Validates build-time values: a positive api_id and a 32-character hexadecimal api_hash.
    pub fn from_build_values(api_id: Option<&str>, api_hash: Option<&str>) -> Option<Self> {
        let api_id: i32 = api_id?.trim().parse().ok().filter(|id| *id > 0)?;
        let api_hash = api_hash?.trim();
        (api_hash.len() == 32 && api_hash.bytes().all(|b| b.is_ascii_hexdigit())).then(|| Self {
            api_id,
            api_hash: api_hash.to_owned(),
        })
    }

    /// Credentials stored with `--set-creds` win; otherwise the built-in ones.
    pub fn resolve(store: &dyn SecretStore) -> Result<Option<Self>, SecretError> {
        Ok(Self::load(store)?.or_else(Self::built_in))
    }

    pub fn load(store: &dyn SecretStore) -> Result<Option<Self>, SecretError> {
        store
            .get(KEY_API_CREDS)?
            .map(|bytes| {
                serde_json::from_slice(&bytes).map_err(|e| SecretError::Format(e.to_string()))
            })
            .transpose()
    }
}

#[cfg(windows)]
pub use dpapi::DpapiFileStore;

#[cfg(windows)]
mod dpapi {
    use super::{SecretError, SecretStore};
    use std::path::PathBuf;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    };

    fn blob(d: &[u8]) -> CRYPT_INTEGER_BLOB {
        CRYPT_INTEGER_BLOB {
            cbData: d.len() as u32,
            pbData: d.as_ptr().cast_mut(),
        }
    }

    fn take(out: CRYPT_INTEGER_BLOB) -> Vec<u8> {
        // SAFETY: on success DPAPI returns a LocalAlloc'd buffer of `cbData` bytes; copied, then freed.
        unsafe {
            let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
            LocalFree(out.pbData.cast());
            v
        }
    }

    /// DPAPI (`CryptProtectData`) bound to the current Windows user plus per-app entropy.
    pub fn protect(data: &[u8], entropy: &[u8]) -> Result<Vec<u8>, SecretError> {
        let (i, e) = (blob(data), blob(entropy));
        let mut out = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: null_mut(),
        };
        // SAFETY: the blobs borrow live slices for the duration of the call.
        let ok = unsafe {
            CryptProtectData(
                &i,
                null(),
                &e,
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 {
            Err(SecretError::Io("CryptProtectData failed".into()))
        } else {
            Ok(take(out))
        }
    }

    pub fn unprotect(data: &[u8], entropy: &[u8]) -> Result<Vec<u8>, SecretError> {
        let (i, e) = (blob(data), blob(entropy));
        let mut out = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: null_mut(),
        };
        // SAFETY: as above.
        let ok = unsafe {
            CryptUnprotectData(
                &i,
                null_mut(),
                &e,
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 {
            Err(SecretError::Decrypt)
        } else {
            Ok(take(out))
        }
    }

    /// One DPAPI-protected file per secret in `dir`.
    pub struct DpapiFileStore {
        dir: PathBuf,
        entropy: Vec<u8>,
    }

    impl DpapiFileStore {
        pub fn new(dir: impl Into<PathBuf>, entropy: &[u8]) -> Result<Self, SecretError> {
            let dir = dir.into();
            std::fs::create_dir_all(&dir).map_err(|e| SecretError::Io(e.to_string()))?;
            Ok(Self {
                dir,
                entropy: entropy.to_vec(),
            })
        }

        fn path(&self, key: &str) -> PathBuf {
            let safe: String = key
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
                .collect();
            self.dir.join(format!("{safe}.dpapi"))
        }
    }

    impl SecretStore for DpapiFileStore {
        fn get(&self, key: &str) -> Result<Option<Vec<u8>>, SecretError> {
            match std::fs::read(self.path(key)) {
                Ok(sealed) => unprotect(&sealed, &self.entropy).map(Some),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(e) => Err(SecretError::Io(e.to_string())),
            }
        }

        fn put(&self, key: &str, value: &[u8]) -> Result<(), SecretError> {
            let sealed = protect(value, &self.entropy)?;
            let path = self.path(key);
            let tmp = path.with_extension("tmp");
            telefs_core::write_synced(&tmp, &sealed).map_err(|e| SecretError::Io(e.to_string()))?;
            std::fs::rename(&tmp, &path).map_err(|e| SecretError::Io(e.to_string()))
        }

        fn remove(&self, key: &str) -> Result<(), SecretError> {
            match std::fs::remove_file(self.path(key)) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    Err(SecretError::Io(e.to_string()))
                }
                _ => Ok(()),
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn roundtrip_wrong_entropy_and_no_plaintext_on_disk() {
            let dir = tempfile::tempdir().unwrap();
            let store = DpapiFileStore::new(dir.path(), b"telefs-test").unwrap();
            assert_eq!(store.get("session").unwrap(), None);
            store.put("session", b"auth-key-bytes").unwrap();
            assert_eq!(store.get("session").unwrap().unwrap(), b"auth-key-bytes");
            let raw = std::fs::read(dir.path().join("session.dpapi")).unwrap();
            assert!(!raw.windows(8).any(|w| w == b"auth-key"));
            // replaced by rename, over a temporary file an interrupted write left behind
            std::fs::write(dir.path().join("session.tmp"), [0u8; 4096]).unwrap();
            store.put("session", b"newer-key").unwrap();
            assert_eq!(store.get("session").unwrap().unwrap(), b"newer-key");
            assert!(!dir.path().join("session.tmp").exists());
            let other = DpapiFileStore::new(dir.path(), b"other-entropy").unwrap();
            assert!(matches!(other.get("session"), Err(SecretError::Decrypt)));
            store.remove("session").unwrap();
            assert_eq!(store.get("session").unwrap(), None);
            store.remove("session").unwrap();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creds_roundtrip_and_are_redacted_in_debug() {
        let store = MemorySecretStore::new();
        assert_eq!(ApiCreds::load(&store).unwrap(), None);
        let c = ApiCreds {
            api_id: 12345,
            api_hash: "deadbeefcafedeadbeefcafedeadbeef".into(),
        };
        c.save(&store).unwrap();
        assert_eq!(ApiCreds::load(&store).unwrap().unwrap(), c);
        assert!(!format!("{c:?}").contains("deadbeef"));
        store.put(KEY_API_CREDS, b"{not json").unwrap();
        assert!(matches!(
            ApiCreds::load(&store),
            Err(SecretError::Format(_))
        ));
    }

    #[test]
    fn invalid_api_credential_shapes_are_rejected_before_storage() {
        let store = MemorySecretStore::new();
        for creds in [
            ApiCreds {
                api_id: 12,
                api_hash: "0123456789abcdef0123456789abcdef".into(),
            },
            ApiCreds {
                api_id: 12345,
                api_hash: "0123456789abcdef0123456789abcdeg".into(),
            },
            ApiCreds {
                api_id: 12345,
                api_hash: "0123456789abcdef0123456789abcde".into(),
            },
        ] {
            assert!(matches!(creds.save(&store), Err(SecretError::Format(_))));
            assert_eq!(store.get(KEY_API_CREDS).unwrap(), None);
        }

        let valid = ApiCreds {
            api_id: 12345,
            api_hash: "0123456789abcdef0123456789abcdef".into(),
        };
        valid.save(&store).unwrap();
        assert_eq!(ApiCreds::load(&store).unwrap(), Some(valid));
    }
}
