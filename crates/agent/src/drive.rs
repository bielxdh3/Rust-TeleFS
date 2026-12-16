//! Persistent drive records and the wrapped-key file. Neither holds a secret in the clear:
//! the key file is the password-wrapped master key.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use telefs_core::cache::Cache;
use telefs_core::crypto::KeyStore;
use telefs_core::db::Db;
use telefs_core::error::{CoreError, Result as CoreResult};
use telefs_ipc::protocol::{DEFAULT_SNAPSHOT_INTERVAL_SECS, DriveOptions, WriteMode};
use telefs_ipc::write_buffer::{MIGRATION_MARKER, default_mb, effective_mb, machine_cap_mb};
use telefs_telegram::transport::{ChannelRef, ChannelRoute};

fn default_snapshot_interval_secs() -> u64 {
    DEFAULT_SNAPSHOT_INTERVAL_SECS
}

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
    /// Set once the drive was mounted with its key: from then on remote parts and snapshots may
    /// be encrypted, and only that key can read them, so encryption can no longer be turned off.
    #[serde(default)]
    pub encrypted_data: bool,
    #[serde(default)]
    pub folder_channels: std::collections::BTreeMap<String, ChannelRoute>,
    #[serde(default)]
    pub known_channels: Vec<ChannelRef>,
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
            Ok(f.drives)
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
pub fn cache_dir_for_drive(options: &DriveOptions, root: &Path, drive_id: &str) -> PathBuf {
    options
        .cache_dir
        .as_deref()
        .map(|base| PathBuf::from(base).join(drive_id))
        .unwrap_or_else(|| root.join("cache"))
}

/// The folders that hold only this drive's local data: its own folder under `drives_root`
/// and, with a custom cache location, that location's subfolder named after the drive.
/// Refuses ids that are not one plain folder name, and a cache folder that would contain the
/// agent's own drives folder, so nothing outside the drive's own folders can be listed.
pub fn local_data_dirs(
    drives_root: &Path,
    options: &DriveOptions,
    drive_id: &str,
) -> Result<Vec<PathBuf>, String> {
    let mut parts = Path::new(drive_id).components();
    let plain = matches!(
        (parts.next(), parts.next()),
        (Some(std::path::Component::Normal(name)), None) if name == drive_id
    );
    if !plain || drive_id.contains(['/', '\\', ':']) {
        return Err("the drive has an invalid folder name".into());
    }
    let own = drives_root.join(drive_id);
    let mut dirs = vec![own.clone()];
    if let Some(base) = options
        .cache_dir
        .as_deref()
        .filter(|b| !b.trim().is_empty())
    {
        let cache = PathBuf::from(base).join(drive_id);
        if !cache.is_absolute() || drives_root.starts_with(&cache) {
            return Err("the cache folder is not a safe place to delete from".into());
        }
        if cache != own {
            dirs.push(cache);
        }
    }
    Ok(dirs)
}

pub fn cache_dirty_bytes(options: &DriveOptions, root: &Path, drive_id: &str) -> CoreResult<u64> {
    let db_path = root.join("catalog.db");
    if !db_path.is_file() {
        return Ok(0);
    }
    let db = Db::open(&db_path)?;
    let cache = Cache::open(
        db,
        cache_dir_for_drive(options, root, drive_id),
        options.cache_limit,
    )?;
    Ok(cache.stats()?.dirty_bytes)
}

pub fn volume_config(
    options: &DriveOptions,
    root: &Path,
    drive_id: &str,
) -> telefs_core::volume::VolumeConfig {
    let cache_dir = cache_dir_for_drive(options, root, drive_id);
    telefs_core::volume::VolumeConfig {
        cache_limit: options.cache_limit,
        staging_limit: Some(staging_limit(options.cache_limit)),
        read_cache: options.read_cache,
        cache_dir: Some(cache_dir.clone()),
        disk_free_reserve_percent: DISK_FREE_RESERVE_PERCENT,
        free_space: Some(telefs_core::volume::FreeSpace::new(move || {
            disk_space(&cache_dir)
        })),
        sparse: Some(telefs_sparse::platform()),
        boot_id: telefs_boot::current_boot_id(),
        ..Default::default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WriteSettings {
    pub mode: WriteMode,
    pub buffer_limit_mb: u16,
}

impl Default for WriteSettings {
    fn default() -> Self {
        Self {
            mode: WriteMode::SaferPowerLoss,
            buffer_limit_mb: default_mb(machine_cap_mb()),
        }
    }
}

#[derive(Deserialize)]
#[serde(default)]
struct UiWriteSettings {
    write_mode: WriteMode,
    write_buffer_mb: u16,
}

impl Default for UiWriteSettings {
    fn default() -> Self {
        let settings = WriteSettings::default();
        Self {
            write_mode: settings.mode,
            write_buffer_mb: settings.buffer_limit_mb,
        }
    }
}

/// The UI settings file is the persistent source for the global write mode.
pub fn load_write_settings(path: &Path) -> WriteSettings {
    load_write_settings_for(path, machine_cap_mb())
}

/// [`load_write_settings`] for a PC whose RAM buffer may be at most `cap_mb`. The old 256 MiB
/// default moves up to the new default until the migration marker next to the file exists; a
/// value above the cap is brought down to it.
pub fn load_write_settings_for(path: &Path, cap_mb: u16) -> WriteSettings {
    let fresh = WriteSettings {
        buffer_limit_mb: default_mb(cap_mb),
        ..WriteSettings::default()
    };
    let Ok(bytes) = std::fs::read(path) else {
        return fresh;
    };
    let Ok(settings) = serde_json::from_slice::<UiWriteSettings>(&bytes) else {
        return fresh;
    };
    let migrated = path
        .parent()
        .is_some_and(|dir| dir.join(MIGRATION_MARKER).exists());
    WriteSettings {
        mode: settings.write_mode,
        buffer_limit_mb: effective_mb(settings.write_buffer_mb, migrated, cap_mb),
    }
}

pub fn apply_write_settings(cfg: &mut telefs_core::volume::VolumeConfig, settings: WriteSettings) {
    cfg.memory_staging = settings.mode == WriteMode::SaveSsd;
    if cfg.memory_staging {
        cfg.staging_limit = Some(u64::from(settings.buffer_limit_mb) << 20);
    }
}

/// The durable write queue may use the whole cache; what really stops it is the free-space
/// reserve of the cache disk (see [`DISK_FREE_RESERVE_PERCENT`]). A file of any size goes through
/// it: complete parts are uploaded while the file is still being written and their local bytes
/// are released once confirmed.
pub fn staging_limit(cache_limit: u64) -> u64 {
    cache_limit
}

/// Dirty data on disk may fill the cache folder's disk until this share of it is free.
pub const DISK_FREE_RESERVE_PERCENT: u8 = 10;

/// `(free, total)` bytes of the disk holding `path` (or its nearest existing parent).
#[cfg(windows)]
pub fn disk_space(path: &Path) -> Option<(u64, u64)> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let existing = path.ancestors().find(|p| p.exists())?;
    let wide: Vec<u16> = existing.as_os_str().encode_wide().chain(Some(0)).collect();
    let (mut free, mut total, mut total_free) = (0u64, 0u64, 0u64);
    // SAFETY: `wide` is NUL-terminated and the three outputs are valid u64 locations.
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, &mut total, &mut total_free) };
    (ok != 0 && total > 0).then_some((free, total))
}

#[cfg(not(windows))]
pub fn disk_space(_path: &Path) -> Option<(u64, u64)> {
    None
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
                read_cache: true,
                cache_dir: None,
                auto_mount: true,
            },
            encrypted: false,
            snapshot_interval_secs: DEFAULT_SNAPSHOT_INTERVAL_SECS,
            encrypted_data: false,
            folder_channels: Default::default(),
            known_channels: Vec::new(),
        }
    }

    #[test]
    fn local_data_folders_are_only_the_drives_own_folders() {
        let root = tempfile::tempdir().unwrap();
        let drives = root.path().join("drives");
        let mut options = rec("d1").options;
        assert_eq!(
            local_data_dirs(&drives, &options, "d1").unwrap(),
            vec![drives.join("d1")]
        );
        let custom = root.path().join("custom");
        options.cache_dir = Some(custom.to_string_lossy().into_owned());
        assert_eq!(
            local_data_dirs(&drives, &options, "d1").unwrap(),
            vec![drives.join("d1"), custom.join("d1")]
        );
        for bad in ["", ".", "..", "../x", "a/b", "a\\b", "C:\\x", "d1/.."] {
            assert!(
                local_data_dirs(&drives, &options, bad).is_err(),
                "{bad:?} must be refused"
            );
        }
        // a cache folder that would swallow the agent's own data is refused
        options.cache_dir = Some(root.path().to_string_lossy().into_owned());
        assert!(local_data_dirs(&drives, &options, "drives").is_err());
        options.cache_dir = Some(drives.to_string_lossy().into_owned());
        assert_eq!(
            local_data_dirs(&drives, &options, "d1").unwrap().len(),
            1,
            "the same folder is not listed twice"
        );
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
    fn older_drive_records_default_to_no_folder_routes() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("drives.json");
        let mut file = serde_json::to_value(DrivesFile {
            version: 1,
            drives: vec![rec("legacy")],
        })
        .unwrap();
        let drive = file["drives"][0].as_object_mut().unwrap();
        drive.remove("folder_channels");
        drive.remove("known_channels");
        std::fs::write(&p, serde_json::to_vec(&file).unwrap()).unwrap();

        let loaded = load_drives(&p).unwrap();
        assert_eq!(loaded, vec![rec("legacy")]);
    }

    /// Regression: core only detects a reboot (and marks unflushed data `unverified`) when the caller
    /// passes the boot id; without it the check silently never runs.
    #[test]
    fn volumes_are_opened_with_the_current_boot_id() {
        let mut drive = rec("volume-config");
        drive.options.cache_limit = 5;
        let root = Path::new("volume-config-root");
        let cfg = volume_config(&drive.options, root, &drive.id);
        assert_eq!(cfg.cache_limit, 5);
        assert!(cfg.read_cache);
        assert_eq!(cfg.cache_dir, Some(root.join("cache")));
        match (cfg.boot_id.as_deref(), telefs_boot::current_boot_id()) {
            (Some(configured), Some(current)) => {
                assert!(telefs_core::boot::same_boot(configured, &current));
            }
            (None, None) => {}
            (configured, current) => {
                panic!("boot id availability changed: {configured:?} / {current:?}")
            }
        }
        #[cfg(windows)]
        assert!(cfg.boot_id.is_some(), "Windows always has a boot id");
    }

    #[test]
    fn the_ui_write_mode_and_buffer_configure_new_volumes() {
        let temp = tempfile::tempdir().unwrap();
        let settings_path = temp.path().join("ui-settings.json");
        std::fs::write(
            &settings_path,
            br#"{"write_mode":"save_ssd","write_buffer_mb":96}"#,
        )
        .unwrap();
        let settings = load_write_settings(&settings_path);
        assert_eq!(settings.mode, WriteMode::SaveSsd);
        assert_eq!(settings.buffer_limit_mb, 96);

        let drive = rec("write-mode");
        let mut cfg = volume_config(&drive.options, temp.path(), &drive.id);
        apply_write_settings(&mut cfg, settings);
        assert!(cfg.memory_staging);
        assert_eq!(cfg.staging_limit, Some(96 << 20));
    }

    #[test]
    fn old_settings_keep_disk_staging_and_invalid_ram_limits_are_clamped() {
        let temp = tempfile::tempdir().unwrap();
        let settings_path = temp.path().join("ui-settings.json");
        std::fs::write(
            &settings_path,
            br#"{"theme":"dark","write_buffer_mb":9999}"#,
        )
        .unwrap();
        let settings = load_write_settings(&settings_path);
        assert_eq!(settings.mode, WriteMode::SaferPowerLoss);
        assert_eq!(settings.buffer_limit_mb, machine_cap_mb());

        let drive = rec("safe-mode");
        let mut cfg = volume_config(&drive.options, temp.path(), &drive.id);
        apply_write_settings(&mut cfg, settings);
        assert!(!cfg.memory_staging);
        assert_eq!(
            cfg.staging_limit,
            Some(staging_limit(drive.options.cache_limit))
        );
    }

    #[test]
    fn custom_read_cache_uses_a_drive_specific_folder_and_can_be_disabled() {
        let drive = DriveOptions {
            mount_point: "T:".into(),
            label: "TeleFS".into(),
            cache_limit: 20,
            read_cache: false,
            cache_dir: Some(r"E:\TeleFS-cache".into()),
            auto_mount: true,
        };
        let cfg = volume_config(&drive, Path::new("volume"), "drive-1");
        assert!(!cfg.read_cache);
        assert_eq!(
            cfg.cache_dir,
            Some(PathBuf::from(r"E:\TeleFS-cache\drive-1"))
        );
    }

    #[test]
    fn dirty_cache_data_is_counted_before_a_location_change() {
        use telefs_core::catalog::{Catalog, ROOT_ID};

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("volume");
        std::fs::create_dir_all(&root).unwrap();
        let db = Db::open(&root.join("catalog.db")).unwrap();
        let node = Catalog::new(db.clone()).create(ROOT_ID, "file").unwrap().id;
        let cache = Cache::open(db, root.join("cache"), 10).unwrap();
        cache.begin_dirty(node, 0, 0, 1).unwrap();
        cache.mark_resident(node, &[0], 1).unwrap();
        cache.write_bytes(node, 0, b"x").unwrap();

        let drive = rec("dirty-cache");
        assert_eq!(
            cache_dirty_bytes(&drive.options, &root, &drive.id).unwrap(),
            1
        );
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
        let k = create_key(&ks, "password", fast).unwrap();
        assert!(unlock_key(&ks, "bad").is_err());
        change_password(&ks, "password", "password2", fast).unwrap();
        assert!(unlock_key(&ks, "password").is_err());
        assert!(unlock_key(&ks, "password2").unwrap() == k);
    }
}
