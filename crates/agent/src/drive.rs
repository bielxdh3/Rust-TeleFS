//! Persistent drive records and the wrapped-key file. Neither holds a secret in the clear:
//! the key file is the password-wrapped master key.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use telefs_core::crypto::KeyStore;
use telefs_core::error::{CoreError, Result as CoreResult};
use telefs_ipc::protocol::{
    DEFAULT_SNAPSHOT_INTERVAL_SECS, DriveOptions, MAX_SNAPSHOT_INTERVAL_SECS,
    MIN_SNAPSHOT_INTERVAL_SECS,
};
use telefs_telegram::transport::{ChannelRef, ChannelRoute};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriveRecord {
    pub id: String,
    pub name: String,
    pub channel_id: i64,
    pub access_hash: i64,
    pub options: DriveOptions,
    pub encrypted: bool,
    #[serde(default = "default_snapshot_interval_secs")]
    pub snapshot_interval_secs: u64,
    /// Once mounted with its key, encrypted data may exist remotely and encryption cannot be
    /// disabled safely.
    #[serde(default)]
    pub encrypted_data: bool,
    #[serde(default)]
    pub folder_channels: std::collections::BTreeMap<String, ChannelRoute>,
    #[serde(default)]
    pub known_channels: Vec<ChannelRef>,
}

fn default_snapshot_interval_secs() -> u64 {
    DEFAULT_SNAPSHOT_INTERVAL_SECS
}

#[derive(Debug, Serialize, Deserialize, Default)]
struct DrivesFile {
    version: u32,
    drives: Vec<DriveRecord>,
}

pub fn load_drives(path: &Path) -> Result<Vec<DriveRecord>, String> {
    match std::fs::read(path) {
        Ok(b) => {
            let f: DrivesFile =
                serde_json::from_slice(&b).map_err(|e| format!("drives.json is damaged: {e}"))?;
            if f.version != 1 {
                return Err(format!("drives.json has unsupported version {}", f.version));
            }
            let mut drives = f.drives;
            for drive in &mut drives {
                drive.snapshot_interval_secs = drive
                    .snapshot_interval_secs
                    .clamp(MIN_SNAPSHOT_INTERVAL_SECS, MAX_SNAPSHOT_INTERVAL_SECS);
            }
            Ok(drives)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e.to_string()),
    }
}

/// Write to a temp file, then rename: a crash never leaves a half-written list.
pub fn save_drives(path: &Path, drives: &[DriveRecord]) -> Result<(), String> {
    let dir = path.parent().ok_or("no parent directory")?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let json = serde_json::to_vec_pretty(&DrivesFile {
        version: 1,
        drives: drives.to_vec(),
    })
    .map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, json).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

/// Config every mounted volume is opened with. `boot_id` lets core notice a reboot and mark
/// unflushed data `unverified` instead of uploading possibly damaged bytes.
pub fn volume_config(cache_limit: u64) -> telefs_core::volume::VolumeConfig {
    telefs_core::volume::VolumeConfig {
        cache_limit,
        boot_id: telefs_boot::current_boot_id(),
        ..Default::default()
    }
}

/// New drive id: 16 random bytes in lowercase hex (valid per `valid_drive_id`).
pub fn new_drive_id() -> String {
    let mut b = [0u8; 8];
    getrandom::fill(&mut b).expect("random");
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// The password-wrapped master key of one drive, in a file next to its volume.
pub struct FileKeyStore(pub PathBuf);

impl KeyStore for FileKeyStore {
    fn load(&self) -> CoreResult<Option<Vec<u8>>> {
        match std::fs::read(&self.0) {
            Ok(b) => Ok(Some(b)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(CoreError::Io(e)),
        }
    }

    fn save(&self, blob: &[u8]) -> CoreResult<()> {
        if let Some(d) = self.0.parent() {
            std::fs::create_dir_all(d)?;
        }
        let tmp = self.0.with_extension("tmp");
        std::fs::write(&tmp, blob)?;
        std::fs::rename(&tmp, &self.0)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use telefs_core::crypto::{KdfParams, change_password, create_key, unlock_key};

    fn rec(id: &str) -> DriveRecord {
        DriveRecord {
            id: id.into(),
            name: "n".into(),
            channel_id: 5,
            access_hash: 6,
            options: DriveOptions {
                mount_point: "X:".into(),
                label: "L".into(),
                cache_limit: 10,
                auto_mount: true,
            },
            encrypted: false,
            snapshot_interval_secs: default_snapshot_interval_secs(),
            encrypted_data: false,
            folder_channels: Default::default(),
            known_channels: Vec::new(),
        }
    }

    #[test]
    fn drives_round_trip_and_missing_file_is_empty() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("sub").join("drives.json");
        assert!(load_drives(&p).unwrap().is_empty());
        save_drives(&p, &[rec("a"), rec("b")]).unwrap();
        assert_eq!(load_drives(&p).unwrap(), vec![rec("a"), rec("b")]);
        std::fs::write(&p, b"{not json").unwrap();
        assert!(load_drives(&p).is_err());
        std::fs::write(&p, br#"{"version":9,"drives":[]}"#).unwrap();
        assert!(load_drives(&p).unwrap_err().contains("unsupported"));
    }

    #[test]
    fn loading_drives_clamps_invalid_snapshot_intervals() {
        use telefs_ipc::protocol::{MAX_SNAPSHOT_INTERVAL_SECS, MIN_SNAPSHOT_INTERVAL_SECS};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("drives.json");
        let mut low = rec("low");
        low.snapshot_interval_secs = 0;
        let mut high = rec("high");
        high.snapshot_interval_secs = MAX_SNAPSHOT_INTERVAL_SECS + 1;
        save_drives(&path, &[low, high]).unwrap();

        let loaded = load_drives(&path).unwrap();
        assert_eq!(loaded[0].snapshot_interval_secs, MIN_SNAPSHOT_INTERVAL_SECS);
        assert_eq!(loaded[1].snapshot_interval_secs, MAX_SNAPSHOT_INTERVAL_SECS);
    }

    /// Regression: core only detects a reboot (and marks unflushed data `unverified`) when the caller
    /// passes the boot id; without it the check silently never runs.
    #[test]
    fn volumes_are_opened_with_the_current_boot_id() {
        let cfg = volume_config(5);
        assert_eq!(cfg.cache_limit, 5);
        let current = telefs_boot::current_boot_id();
        assert_eq!(cfg.boot_id.is_some(), current.is_some());
        if let (Some(configured), Some(current)) = (cfg.boot_id.as_deref(), current.as_deref()) {
            assert!(
                telefs_core::boot::same_boot(configured, current),
                "volume config must use the current boot identity"
            );
        }
        #[cfg(windows)]
        assert!(cfg.boot_id.is_some(), "Windows always has a boot id");
    }

    #[test]
    fn ids_are_valid_and_unique() {
        let a = new_drive_id();
        assert!(telefs_ipc::protocol::valid_drive_id(&a));
        assert_ne!(a, new_drive_id());
    }

    #[test]
    fn key_file_works_with_core_password_flow() {
        let d = tempfile::tempdir().unwrap();
        let ks = FileKeyStore(d.path().join("k").join("key.bin"));
        let fast = KdfParams {
            memory_kib: 8,
            iterations: 1,
            parallelism: 1,
        };
        let k = create_key(&ks, "pw", fast).unwrap();
        assert!(unlock_key(&ks, "bad").is_err());
        change_password(&ks, "pw", "pw2", fast).unwrap();
        assert!(unlock_key(&ks, "pw").is_err());
        assert!(unlock_key(&ks, "pw2").unwrap() == k);
    }
}
