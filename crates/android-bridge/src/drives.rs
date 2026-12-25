//! The drives of this phone: which ones there are and the single open volume of each.
//!
//! A process has one [`Registry`], shared by the provider, the screens and the service, so that
//! no drive is ever open twice. Passwords and the wrapped key are the caller's: nothing here
//! keeps them. A drive without a local catalog opens empty; restoring one from the channel's
//! snapshot is not done here.

use crate::error::{BridgeError, ErrorCode};
use crate::facade::Drive;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use telefs_core::crypto::{KeyStore, unlock_key};
use telefs_core::error::CoreError;
use telefs_core::volume::{DeviceResourceProfile, Volume, VolumeConfig};
use telefs_telegram::storage::{StorageConfig, TelegramStorage};
use telefs_telegram::transport::{ChannelRef, Transport};
use tokio_util::sync::CancellationToken;

type Result<T> = std::result::Result<T, BridgeError>;

const LIST_VERSION: u32 = 1;

/// What the app reads from the phone before opening drives.
#[derive(Debug, Clone, Copy)]
pub struct Device {
    pub total_memory_bytes: u64,
    /// Free on the disk that holds the app's files.
    pub free_storage_bytes: u64,
    /// `Settings.Global.BOOT_COUNT`, used when the kernel's boot id cannot be read.
    pub boot_count: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriveRecord {
    /// Also the name of the drive's folder: letters, digits, `-` and `_`.
    pub id: String,
    pub name: String,
    pub channel_id: i64,
    pub access_hash: i64,
    pub encrypted: bool,
}

#[derive(Serialize, Deserialize)]
struct DriveList {
    version: u32,
    drives: Vec<DriveRecord>,
}

/// How a drive's Telegram storage is set up: uploads draw on the same RAM as the volume's buffer.
pub fn storage_config(config: &VolumeConfig) -> StorageConfig {
    StorageConfig {
        upload_ram_budget: config.ram_budget.clone(),
        ..StorageConfig::default()
    }
}

type OpenVolumes<T> = HashMap<String, Volume<TelegramStorage<T>>>;

pub struct Registry<T: Transport> {
    dir: PathBuf,
    transport: Arc<T>,
    /// One for all drives, so they share one RAM budget.
    profile: DeviceResourceProfile,
    boot_id: Option<String>,
    /// Held while the list changes and while a drive opens, so only one password is derived at
    /// a time (Argon2id takes 64 MiB).
    open: Mutex<OpenVolumes<T>>,
}

impl<T: Transport> Registry<T> {
    /// `dir` is private to the app and excluded from backups.
    pub fn new(dir: impl Into<PathBuf>, transport: Arc<T>, device: Device) -> Self {
        Self {
            dir: dir.into(),
            transport,
            profile: DeviceResourceProfile::from_snapshot(
                device.total_memory_bytes,
                device.free_storage_bytes,
            ),
            boot_id: telefs_boot::android_boot_id(
                telefs_boot::current_boot_id().as_deref(),
                device.boot_count,
            ),
            open: Mutex::default(),
        }
    }

    pub fn drives(&self) -> Result<Vec<DriveRecord>> {
        let bytes = match std::fs::read(self.list_file()) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(CoreError::Io(e).into()),
        };
        let list: DriveList = serde_json::from_slice(&bytes).map_err(|_| ErrorCode::Integrity)?;
        if list.version != LIST_VERSION {
            return Err(ErrorCode::UnsupportedSchema.into());
        }
        Ok(list.drives)
    }

    pub fn add(&self, record: DriveRecord) -> Result<()> {
        let plain = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
        if record.id.is_empty() || !record.id.chars().all(plain) {
            return Err(ErrorCode::InvalidName.into());
        }
        let _turn = self.lock();
        let mut drives = self.drives()?;
        if drives.iter().any(|drive| drive.id == record.id) {
            return Err(ErrorCode::AlreadyExists.into());
        }
        drives.push(record);
        self.save(drives).map_err(|e| CoreError::Io(e).into())
    }

    /// The limits every drive of this phone opens with.
    pub fn volume_config(&self) -> VolumeConfig {
        let mut config = VolumeConfig {
            boot_id: self.boot_id.clone(),
            ..VolumeConfig::default()
        };
        self.profile.apply_to(&mut config);
        config
    }

    /// An encrypted drive needs `unlock` (where its wrapped key is, and the password) the first
    /// time in this process. Once open it stays open, and later calls share its volume.
    pub fn open(
        &self,
        id: &str,
        unlock: Option<(&dyn KeyStore, &str)>,
    ) -> Result<Drive<TelegramStorage<T>>> {
        let mut open = self.lock();
        if let Some(volume) = open.get(id) {
            return Ok(Drive::new(volume.clone()));
        }
        let record = self
            .drives()?
            .into_iter()
            .find(|drive| drive.id == id)
            .ok_or(ErrorCode::NotFound)?;
        let key = if record.encrypted {
            let (store, password) = unlock.ok_or(ErrorCode::KeyUnavailable)?;
            Some(unlock_key(store, password).map_err(|e| match e {
                CoreError::NotFound => ErrorCode::KeyUnavailable.into(),
                e => BridgeError::from(e),
            })?)
        } else {
            None
        };
        let config = self.volume_config();
        let storage = TelegramStorage::new(
            self.transport.clone(),
            ChannelRef {
                id: record.channel_id,
                access_hash: record.access_hash,
            },
            storage_config(&config),
            CancellationToken::new(),
        );
        let root = self.dir.join("drives").join(&record.id).join("vol");
        let drive = Drive::open_drive(&root, Arc::new(storage), config, key.as_ref())?;
        open.insert(record.id, drive.volume.clone());
        Ok(drive)
    }

    fn list_file(&self) -> PathBuf {
        self.dir.join("drives.json")
    }

    /// Written aside and renamed: a crash never leaves half a list.
    fn save(&self, drives: Vec<DriveRecord>) -> std::io::Result<()> {
        let list = DriveList {
            version: LIST_VERSION,
            drives,
        };
        std::fs::create_dir_all(&self.dir)?;
        let temp = self.dir.join("drives.json.tmp");
        let mut file = std::fs::File::create(&temp)?;
        file.write_all(&serde_json::to_vec(&list)?)?;
        file.sync_all()?;
        std::fs::rename(&temp, self.list_file())
    }

    fn lock(&self) -> MutexGuard<'_, OpenVolumes<T>> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
