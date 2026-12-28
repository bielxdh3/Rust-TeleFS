use super::*;
use telefs_core::crypto::{KdfParams, change_password, create_key, unlock_key};
use telefs_core::db::CURRENT_SCHEMA_VERSION;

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
            cache_unlimited: false,
            cache_retention: Default::default(),
            cache_dir: None,
            auto_mount: true,
            size_bytes: telefs_ipc::protocol::DEFAULT_DRIVE_SIZE_BYTES,
            preview_limit: telefs_ipc::protocol::DEFAULT_PREVIEW_BYTES,
            write_buffer_mb: None,
            remember_password: false,
        },
        encrypted: false,
        snapshot_interval_secs: DEFAULT_SNAPSHOT_INTERVAL_SECS,
        snapshot_daily_at: None,
        encrypted_data: false,
        folder_channels: Default::default(),
        known_channels: Vec::new(),
        pending_remote_view_removals: Vec::new(),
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
    let settings = load_write_settings(&settings_path).unwrap();
    assert_eq!(settings.mode, WriteMode::SaveSsd);
    assert_eq!(settings.buffer_limit_mb, 96);

    let drive = rec("write-mode");
    let mut cfg = volume_config(&drive.options, temp.path(), &drive.id);
    apply_write_settings(&mut cfg, settings);
    assert!(cfg.memory_staging);
    assert_eq!(cfg.staging_limit, Some(96 << 20));
}

#[test]
fn upload_part_size_defaults_to_32_mib_and_configures_new_volumes() {
    let temp = tempfile::tempdir().unwrap();
    let settings_path = temp.path().join("ui-settings.json");
    let drive = rec("upload-part-size");

    let defaults = load_write_settings_for(&settings_path, 2048).unwrap();
    let mut cfg = volume_config(&drive.options, temp.path(), &drive.id);
    apply_write_settings(&mut cfg, defaults);
    assert_eq!(cfg.part_size, 32 << 20);

    std::fs::write(&settings_path, br#"{"upload_part_size_mb":64}"#).unwrap();
    let selected = load_write_settings_for(&settings_path, 2048).unwrap();
    let mut cfg = volume_config(&drive.options, temp.path(), &drive.id);
    apply_write_settings(&mut cfg, selected);
    assert_eq!(cfg.part_size, 64 << 20);

    std::fs::write(&settings_path, br#"{"upload_part_size_mb":48}"#).unwrap();
    let invalid = load_write_settings_for(&settings_path, 2048).unwrap();
    let mut cfg = volume_config(&drive.options, temp.path(), &drive.id);
    apply_write_settings(&mut cfg, invalid);
    assert_eq!(cfg.part_size, 32 << 20);
}

#[test]
fn a_missing_settings_file_uses_the_ram_buffer() {
    let temp = tempfile::tempdir().unwrap();
    let settings = load_write_settings(&temp.path().join("ui-settings.json")).unwrap();
    assert_eq!(settings.mode, WriteMode::SaveSsd);
    assert_eq!(WriteSettings::default().mode, WriteMode::SaveSsd);
}

#[test]
fn settings_without_a_write_mode_use_the_ram_buffer_and_invalid_limits_are_clamped() {
    let temp = tempfile::tempdir().unwrap();
    let settings_path = temp.path().join("ui-settings.json");
    std::fs::write(
        &settings_path,
        br#"{"theme":"dark","write_buffer_mb":65535}"#,
    )
    .unwrap();
    let settings = load_write_settings(&settings_path).unwrap();
    assert_eq!(settings.mode, WriteMode::SaveSsd);
    assert_eq!(settings.buffer_limit_mb, machine_cap_mb());

    let drive = rec("ram-mode");
    let mut cfg = volume_config(&drive.options, temp.path(), &drive.id);
    apply_write_settings(&mut cfg, settings);
    assert!(cfg.memory_staging);
    assert_eq!(cfg.staging_limit, Some(u64::from(machine_cap_mb()) << 20));
}

#[test]
fn custom_read_cache_uses_a_drive_specific_folder_and_can_be_disabled() {
    let drive = DriveOptions {
        mount_point: "T:".into(),
        label: "TeleFS".into(),
        cache_limit: 20,
        read_cache: false,
        cache_unlimited: false,
        cache_retention: Default::default(),
        cache_dir: Some(r"E:\TeleFS-cache".into()),
        auto_mount: true,
        size_bytes: telefs_ipc::protocol::DEFAULT_DRIVE_SIZE_BYTES,
        preview_limit: telefs_ipc::protocol::DEFAULT_PREVIEW_BYTES,
        write_buffer_mb: None,
        remember_password: false,
    };
    let cfg = volume_config(&drive, Path::new("volume"), "drive-1");
    assert!(!cfg.read_cache);
    assert_eq!(
        cfg.cache_dir,
        Some(PathBuf::from(format!(
            r"E:\TeleFS-cache\drive-1-v{CURRENT_SCHEMA_VERSION}"
        )))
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
        vec![
            drives.join("d1"),
            custom.join("d1"),
            custom.join(format!("d1-v{CURRENT_SCHEMA_VERSION}"))
        ]
    );
    // the cache an upgrade from 1.2 copied from stays on disk, and goes with the drive
    std::fs::create_dir_all(custom.join("d1-v28")).unwrap();
    assert!(
        local_data_dirs(&drives, &options, "d1")
            .unwrap()
            .contains(&custom.join("d1-v28"))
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
        2,
        "the drive's folder is listed once, next to this release's cache folder"
    );
}

#[test]
fn an_empty_catalog_has_no_dirty_cache_data_and_is_left_alone() {
    let temp = tempfile::tempdir().unwrap();
    let catalog = temp.path().join("catalog.db");
    std::fs::write(&catalog, b"").unwrap();

    let drive = rec("empty-catalog");
    let dirty = cache_dirty_bytes(&drive.options, temp.path(), &drive.id).unwrap();

    assert_eq!(dirty, 0);
    assert_eq!(std::fs::metadata(&catalog).unwrap().len(), 0);
}

/// Regression: a migration marker that could not be looked up was taken for absent, which moved a
/// chosen 256 MiB buffer back up to the default. A link to itself cannot be looked up.
#[test]
fn a_migration_marker_that_cannot_be_looked_up_is_an_error() {
    let temp = tempfile::tempdir().unwrap();
    let settings_path = temp.path().join("ui-settings.json");
    std::fs::write(&settings_path, br#"{"write_buffer_mb":256}"#).unwrap();
    let marker = temp.path().join(telefs_ipc::write_buffer::MIGRATION_MARKER);
    #[cfg(windows)]
    std::os::windows::fs::symlink_file(&marker, &marker).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&marker, &marker).unwrap();

    assert!(load_write_settings_for(&settings_path, 2048).is_err());
}

/// Regression: a damaged settings file stopped the agent although the window's backup of it was
/// good. The window reads the backup then, and both must agree on the write mode.
#[test]
fn a_damaged_settings_file_falls_back_to_the_backup() {
    let temp = tempfile::tempdir().unwrap();
    let settings_path = temp.path().join("ui-settings.json");
    let backup = temp.path().join("ui-settings.json.bak");
    let saved = br#"{"write_mode":"safer_power_loss","write_buffer_mb":96}"#;
    std::fs::write(&backup, saved).unwrap();
    std::fs::write(&settings_path, b"{").unwrap();

    let settings = load_write_settings_for(&settings_path, 2048).unwrap();
    assert_eq!(settings.mode, WriteMode::SaferPowerLoss);
    assert_eq!(settings.buffer_limit_mb, 96);
    assert_eq!(std::fs::read(&settings_path).unwrap(), b"{");

    // between the two renames of a save there may be only the backup
    std::fs::remove_file(&settings_path).unwrap();
    let settings = load_write_settings_for(&settings_path, 2048).unwrap();
    assert_eq!(settings.mode, WriteMode::SaferPowerLoss);

    std::fs::write(&settings_path, b"{").unwrap();
    std::fs::write(&backup, b"{").unwrap();
    assert!(load_write_settings_for(&settings_path, 2048).is_err());
}

/// Regression: a settings file that could not be read just then was replaced by the backup, which
/// holds the settings from before the last save and so maybe the other write mode. A folder in
/// the file's place stands for a file that cannot be read.
#[test]
fn a_settings_file_that_cannot_be_read_does_not_fall_back_to_the_backup() {
    let temp = tempfile::tempdir().unwrap();
    let settings_path = temp.path().join("ui-settings.json");
    std::fs::create_dir(&settings_path).unwrap();
    std::fs::write(
        temp.path().join("ui-settings.json.bak"),
        br#"{"write_mode":"save_ssd"}"#,
    )
    .unwrap();

    assert!(load_write_settings_for(&settings_path, 2048).is_err());
}

#[test]
fn a_stored_backup_interval_under_an_hour_becomes_a_day() {
    for (stored, read) in [
        (300, 86_400),
        (900, 86_400),
        (3_600, 3_600),
        (172_800, 172_800),
    ] {
        let mut json = serde_json::to_value(rec("d1")).unwrap();
        json["snapshot_interval_secs"] = stored.into();
        let record: DriveRecord = serde_json::from_value(json).unwrap();
        assert_eq!(record.snapshot_interval_secs, read, "{stored}");
    }
}
