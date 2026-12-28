//! Persistent drive records and the wrapped-key file. Neither holds a secret in the clear:
//! the key file is the password-wrapped master key.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use telefs_core::cache::Cache;
use telefs_core::crypto::KeyStore;
use telefs_core::db::{CURRENT_SCHEMA_VERSION, Db};
use telefs_core::error::{CoreError, Result as CoreResult};
use telefs_core::volume::try_holds_a_catalog;
use telefs_ipc::protocol::{
    DEFAULT_SNAPSHOT_INTERVAL_SECS, DEFAULT_UPLOAD_PART_SIZE_MB, DriveOptions,
    MIN_SNAPSHOT_INTERVAL_SECS, UPLOAD_PART_SIZE_MB_OPTIONS, WriteMode,
};
use telefs_ipc::write_buffer::{MIGRATION_MARKER, default_mb, effective_mb, machine_cap_mb};
use telefs_telegram::transport::{ChannelRef, ChannelRoute};

fn default_snapshot_interval_secs() -> u64 {
    DEFAULT_SNAPSHOT_INTERVAL_SECS
}

/// Intervals under an hour are no longer offered (the old default was 15 minutes).
fn stored_snapshot_interval_secs<'de, D>(deserializer: D) -> Result<u64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let secs = u64::deserialize(deserializer)?;
    Ok(if secs < MIN_SNAPSHOT_INTERVAL_SECS {
        DEFAULT_SNAPSHOT_INTERVAL_SECS
    } else {
        secs
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriveRecord {
    pub id: String,
    pub name: String,
    pub channel_id: i64,
    pub access_hash: i64,
    pub options: DriveOptions,
    pub encrypted: bool,
    #[serde(
        default = "default_snapshot_interval_secs",
        deserialize_with = "stored_snapshot_interval_secs"
    )]
    pub snapshot_interval_secs: u64,
    /// Minutes after local midnight; overrides the interval.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_daily_at: Option<u16>,
    /// Set once the drive was mounted with its key: from then on remote parts and snapshots may
    /// be encrypted, and only that key can read them, so encryption can no longer be turned off.
    #[serde(default)]
    pub encrypted_data: bool,
    #[serde(default)]
    pub folder_channels: std::collections::BTreeMap<String, ChannelRoute>,
    #[serde(default)]
    pub known_channels: Vec<ChannelRef>,
    /// Imported view roots to remove before this drive is next mounted.
    #[serde(default)]
    pub pending_remote_view_removals: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize, Default)]
struct DrivesFile {
    version: u32,
    drives: Vec<DriveRecord>,
}

/// The drive options 1.0.x knows. It refuses a file with any other, so the rest is kept in a
/// sidecar file it never opens.
const FIRST_RELEASE_OPTIONS: [&str; 6] = [
    "mount_point",
    "label",
    "cache_limit",
    "read_cache",
    "cache_dir",
    "auto_mount",
];

pub(crate) type Sidecar = serde_json::Map<String, serde_json::Value>;

pub(crate) fn read_sidecar(path: &Path) -> Sidecar {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

pub(crate) fn write_file_atomically(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = path.with_extension("json.tmp");
    telefs_core::write_synced(&tmp, bytes).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

pub fn load_drives(path: &Path) -> Result<Vec<DriveRecord>, String> {
    match std::fs::read(path) {
        Ok(b) => {
            let damaged = |e: serde_json::Error| format!("drives.json is damaged: {e}");
            let mut value: serde_json::Value = serde_json::from_slice(&b).map_err(damaged)?;
            let sidecar = read_sidecar(&path.with_file_name("drive-options.json"));
            // written by an earlier 1.2 with everything in one place
            let mut wide = false;
            for drive in value["drives"].as_array_mut().into_iter().flatten() {
                let extra = drive["id"].as_str().and_then(|id| sidecar.get(id)).cloned();
                let Some(options) = drive["options"].as_object_mut() else {
                    continue;
                };
                if options
                    .keys()
                    .any(|key| !FIRST_RELEASE_OPTIONS.contains(&key.as_str()))
                {
                    wide = true;
                } else if let Some(serde_json::Value::Object(extra)) = extra {
                    options.extend(extra);
                }
            }
            let f: DrivesFile = serde_json::from_value(value).map_err(damaged)?;
            if f.version != 1 {
                return Err(format!("drives.json has unsupported version {}", f.version));
            }
            if wide {
                save_drives(path, &f.drives)?;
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
    let mut value = serde_json::to_value(DrivesFile {
        version: 1,
        drives: drives.to_vec(),
    })
    .map_err(|e| e.to_string())?;
    let sidecar_path = path.with_file_name("drive-options.json");
    // merged, so a failure between the two writes loses no drive's options
    let mut sidecar = read_sidecar(&sidecar_path);
    for drive in value["drives"].as_array_mut().into_iter().flatten() {
        let Some(id) = drive["id"].as_str().map(str::to_owned) else {
            continue;
        };
        let Some(options) = drive["options"].as_object_mut() else {
            continue;
        };
        let mut extra = Sidecar::new();
        options.retain(|key, value| {
            let known = FIRST_RELEASE_OPTIONS.contains(&key.as_str());
            if !known {
                extra.insert(key.clone(), value.take());
            }
            known
        });
        sidecar.insert(id, extra.into());
    }
    let extra = serde_json::to_vec_pretty(&sidecar).map_err(|e| e.to_string())?;
    write_file_atomically(&sidecar_path, &extra)?;
    let json = serde_json::to_vec_pretty(&value).map_err(|e| e.to_string())?;
    write_file_atomically(path, &json)
}

/// Config every mounted volume is opened with. `boot_id` lets core notice a reboot and mark
/// unflushed data `unverified` instead of uploading possibly damaged bytes.
pub fn cache_dir_for_drive(options: &DriveOptions, root: &Path, drive_id: &str) -> PathBuf {
    custom_cache_base(options, drive_id)
        .map(|own| telefs_core::upgrade::custom_cache_dir(&own))
        .unwrap_or_else(|| root.join("cache"))
}

/// The drive's folder under a custom cache location, as releases up to 1.0.2 use it.
pub fn custom_cache_base(options: &DriveOptions, drive_id: &str) -> Option<PathBuf> {
    options
        .cache_dir
        .as_deref()
        .map(|base| PathBuf::from(base).join(drive_id))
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
        let current = telefs_core::upgrade::custom_cache_dir(&cache);
        // an upgrade leaves behind the cache of the release it copied from
        for schema in 1..CURRENT_SCHEMA_VERSION {
            let older = telefs_core::upgrade::cache_of(&cache, schema);
            if older.try_exists().unwrap_or(true) {
                dirs.push(older);
            }
        }
        if cache != own {
            dirs.push(cache);
        }
        dirs.push(current);
    }
    Ok(dirs)
}

pub fn cache_dirty_bytes(options: &DriveOptions, root: &Path, drive_id: &str) -> CoreResult<u64> {
    let db_path = root.join("catalog.db");
    if !try_holds_a_catalog(root)? {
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
    let cache_limit = if options.cache_unlimited {
        u64::MAX
    } else {
        options.cache_limit
    };
    telefs_core::volume::VolumeConfig {
        cache_limit,
        staging_limit: Some(staging_limit(cache_limit)),
        cache_retention: Some(options.cache_retention.duration()),
        read_cache: options.read_cache,
        preview_limit: options.preview_limit,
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
    pub upload_part_size_mb: u16,
}

impl Default for WriteSettings {
    fn default() -> Self {
        Self {
            mode: WriteMode::SaveSsd,
            buffer_limit_mb: default_mb(machine_cap_mb(), 1),
            upload_part_size_mb: DEFAULT_UPLOAD_PART_SIZE_MB,
        }
    }
}

#[derive(Deserialize)]
#[serde(default)]
struct UiWriteSettings {
    write_mode: WriteMode,
    write_buffer_mb: u16,
    upload_part_size_mb: u16,
}

impl Default for UiWriteSettings {
    fn default() -> Self {
        let settings = WriteSettings::default();
        Self {
            write_mode: settings.mode,
            write_buffer_mb: settings.buffer_limit_mb,
            upload_part_size_mb: settings.upload_part_size_mb,
        }
    }
}

/// Whether the app speaks Portuguese: the language saved by the window or, when it follows
/// Windows, the Windows display language.
pub fn is_portuguese(ui_settings: &Path) -> bool {
    #[derive(Deserialize)]
    struct Language {
        language: Option<String>,
    }
    let saved = [
        ui_settings.to_path_buf(),
        ui_settings.with_extension("json.bak"),
    ]
    .iter()
    .find_map(|file| serde_json::from_slice::<Language>(&std::fs::read(file).ok()?).ok())
    .and_then(|settings| settings.language);
    match saved {
        Some(code) => code.eq_ignore_ascii_case("pt-BR"),
        None => windows_is_portuguese(),
    }
}

fn windows_is_portuguese() -> bool {
    #[cfg(windows)]
    {
        // SAFETY: takes no arguments and only returns a language id
        let id = unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() };
        id & 0x3ff == 0x16
    }
    #[cfg(not(windows))]
    false
}

/// The UI settings file is the persistent source for the global write mode.
pub fn load_write_settings(path: &Path) -> Result<WriteSettings, String> {
    load_write_settings_for(path, machine_cap_mb())
}

/// [`load_write_settings`] for a PC whose RAM buffer may be at most `cap_mb`. The old 256 MiB
/// default moves up to the new default until the migration marker next to the file exists; a
/// value above the cap is brought down to it. Like the window, it reads the `.bak` of a file that
/// is missing or damaged. A failed read is an error instead: the backup holds the settings from
/// before the last save. Only two missing files mean the defaults.
pub fn load_write_settings_for(path: &Path, cap_mb: u16) -> Result<WriteSettings, String> {
    let fresh = WriteSettings {
        buffer_limit_mb: default_mb(cap_mb, 1),
        ..WriteSettings::default()
    };
    let unreadable = |e: &dyn std::fmt::Display| format!("cannot read {}: {e}", path.display());
    let read = |file: &Path| match std::fs::read(file) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(unreadable(&e)),
    };
    let parse = |bytes: Vec<u8>| {
        serde_json::from_slice::<UiWriteSettings>(&bytes).map_err(|e| unreadable(&e))
    };
    let backup = || {
        read(&path.with_extension("json.bak"))?
            .map(parse)
            .transpose()
    };
    let found = match read(path)? {
        None => backup()?,
        Some(bytes) => Some(match parse(bytes) {
            Ok(settings) => settings,
            // the first failure is the one to report
            Err(e) => {
                let settings = backup().ok().flatten().ok_or_else(|| e.clone())?;
                tracing::warn!("{e}; using its backup");
                settings
            }
        }),
    };
    let Some(settings) = found else {
        return Ok(fresh);
    };
    let migrated = match path.parent() {
        Some(dir) => dir
            .join(MIGRATION_MARKER)
            .try_exists()
            .map_err(|e| unreadable(&e))?,
        None => false,
    };
    Ok(WriteSettings {
        mode: settings.write_mode,
        buffer_limit_mb: effective_mb(settings.write_buffer_mb, migrated, cap_mb),
        upload_part_size_mb: if UPLOAD_PART_SIZE_MB_OPTIONS.contains(&settings.upload_part_size_mb)
        {
            settings.upload_part_size_mb
        } else {
            DEFAULT_UPLOAD_PART_SIZE_MB
        },
    })
}

pub fn apply_write_settings(cfg: &mut telefs_core::volume::VolumeConfig, settings: WriteSettings) {
    cfg.memory_staging = settings.mode == WriteMode::SaveSsd;
    cfg.part_size = u64::from(settings.upload_part_size_mb) << 20;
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
        telefs_core::write_synced(&tmp, blob)?;
        std::fs::rename(&tmp, &self.0)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
