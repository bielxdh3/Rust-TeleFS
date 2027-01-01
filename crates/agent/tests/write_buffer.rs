//! Write settings: the RAM buffer's size rules and the disk queue's free-space reserve.
use std::path::Path;
use telefs_agent::drive::{WriteSettings, load_write_settings_for, staging_limit, volume_config};
use telefs_ipc::protocol::{DriveOptions, WriteMode};
use telefs_ipc::write_buffer::MIGRATION_MARKER;

fn settings_file(dir: &Path, json: &str, migrated: bool) -> std::path::PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let path = dir.join("ui-settings.json");
    std::fs::write(&path, json).unwrap();
    if migrated {
        std::fs::write(dir.join(MIGRATION_MARKER), b"").unwrap();
    }
    path
}

fn dir(name: &str) -> std::path::PathBuf {
    let d = std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .join(format!("write-buffer-{name}"));
    let _ = std::fs::remove_dir_all(&d);
    d
}

#[test]
fn a_new_drive_gets_one_gib_or_the_pc_cap() {
    let missing = dir("missing").join("ui-settings.json");
    assert_eq!(
        load_write_settings_for(&missing, 16384)
            .unwrap()
            .buffer_limit_mb,
        1024
    );
    assert_eq!(
        load_write_settings_for(&missing, 4096)
            .unwrap()
            .buffer_limit_mb,
        819
    );
}

#[test]
fn the_old_256_default_moves_up_once_but_a_marked_value_stays() {
    let old = settings_file(
        &dir("old"),
        r#"{"write_mode":"save_ssd","write_buffer_mb":256}"#,
        false,
    );
    assert_eq!(
        load_write_settings_for(&old, 16384)
            .unwrap()
            .buffer_limit_mb,
        1024
    );
    let kept = settings_file(
        &dir("kept"),
        r#"{"write_mode":"save_ssd","write_buffer_mb":256}"#,
        true,
    );
    assert_eq!(
        load_write_settings_for(&kept, 16384)
            .unwrap()
            .buffer_limit_mb,
        256
    );
    let chosen = settings_file(&dir("chosen"), r#"{"write_buffer_mb":512}"#, false);
    assert_eq!(
        load_write_settings_for(&chosen, 16384)
            .unwrap()
            .buffer_limit_mb,
        512
    );
}

#[test]
fn a_saved_value_above_the_pc_memory_is_brought_down_to_it() {
    let big = settings_file(&dir("big"), r#"{"write_buffer_mb":8192}"#, true);
    let got: WriteSettings = load_write_settings_for(&big, 4096).unwrap();
    assert_eq!(got.buffer_limit_mb, 4096);
    assert_eq!(got.mode, WriteMode::SaveSsd);
}

#[test]
fn the_disk_queue_may_use_the_whole_cache_and_leaves_ten_percent_of_the_disk_free() {
    let cache_limit = 50u64 << 30;
    assert_eq!(staging_limit(cache_limit), cache_limit);
    let root = dir("volume");
    std::fs::create_dir_all(&root).unwrap();
    let options = DriveOptions {
        mount_point: "X:".into(),
        label: "TeleFS".into(),
        cache_limit,
        read_cache: true,
        cache_unlimited: false,
        cache_retention: Default::default(),
        cache_dir: Some(root.join("cache").to_string_lossy().into_owned()),
        auto_mount: false,
        size_bytes: telefs_ipc::protocol::DEFAULT_DRIVE_SIZE_BYTES,
        preview_limit: telefs_ipc::protocol::DEFAULT_PREVIEW_BYTES,
        write_buffer_mb: None,
        remember_password: false,
        direct_upload: false,
    };
    let cfg = volume_config(&options, &root, "d1");
    assert_eq!(cfg.disk_free_reserve_percent, 10);
    let (free, total) = cfg
        .free_space
        .expect("the free space of the cache disk is read live")
        .get()
        .expect("the disk answers");
    assert!(total > 0 && free <= total);
}
