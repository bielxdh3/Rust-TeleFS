//! The calls the app makes for earlier versions of files.

use std::sync::Arc;
use telefs_android_bridge::facade::Drive;
use telefs_android_bridge::ffi;
use telefs_android_bridge::runtime::Cancellation;
use telefs_core::catalog::ROOT_ID;
use telefs_core::storage::MemoryStorage;
use telefs_core::volume::{VersionRules, VolumeConfig};

fn open(dir: &tempfile::TempDir) -> Drive<MemoryStorage> {
    let config = VolumeConfig {
        disk_free_reserve_percent: 0,
        ..VolumeConfig::default()
    };
    Drive::open_drive(dir.path(), Arc::new(MemoryStorage::new()), config, None).unwrap()
}

async fn save(drive: &Drive<MemoryStorage>, id: u64, data: &[u8]) {
    let file = drive.open(id).unwrap();
    let cancel = Cancellation::new();
    file.truncate(0, &cancel).await.unwrap();
    file.write_at(0, data.to_vec(), &cancel).await.unwrap();
    file.close().unwrap();
    drive.run_uploads(|| true, &cancel).await.unwrap();
}

#[tokio::test]
async fn versions_are_listed_restored_and_deleted_and_their_folder_is_not_listed() {
    let dir = tempfile::tempdir().unwrap();
    let drive = open(&dir);
    drive
        .set_version_rules(&VersionRules {
            on: true,
            minutes_apart: 0,
            ..VersionRules::default()
        })
        .unwrap();
    let file = drive.create_file(ROOT_ID, "a.txt").unwrap();
    let id = file.stat().unwrap().id;
    file.close().unwrap();
    save(&drive, id, b"one").await;
    save(&drive, id, b"two two").await;

    let versions = drive.versions(id).unwrap();
    assert_eq!(versions.len(), 1);
    assert_eq!(drive.all_versions().unwrap(), versions);
    let names: Vec<_> = drive
        .list_children(ROOT_ID, 0, 10)
        .unwrap()
        .into_iter()
        .map(|n| n.name)
        .collect();
    assert_eq!(
        names,
        ["a.txt"],
        "the app shows versions in their own screen"
    );

    assert_eq!(drive.restore_version(versions[0].id).unwrap().size, 3);
    let versions = drive.versions(id).unwrap();
    assert_eq!(versions.len(), 2);
    drive.delete_version(versions[0].id).unwrap();
    assert_eq!(drive.all_versions().unwrap().len(), 1);
}

#[tokio::test]
async fn the_settings_cross_the_bridge_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let drive = ffi::Drive::wrap(open(&dir));
    let folder = drive.mkdir(ROOT_ID, "docs".into()).unwrap().id;
    let mut settings = drive.version_rules().unwrap();
    assert!(!settings.on);
    assert_eq!(settings.ignored, ["log", "temp", "tmp"]);

    settings.on = true;
    settings.per_file = 3;
    settings.minutes_apart = 1;
    settings.days = 7;
    settings.max_bytes = Some(1 << 30);
    settings.folders = vec![folder];
    settings.ignored = vec!["bak".into()];
    settings.count_renames = true;
    drive.set_version_rules(settings.clone()).unwrap();

    assert_eq!(drive.version_rules().unwrap(), settings);
    assert!(drive.all_versions().unwrap().is_empty());
    assert!(drive.versions(folder).unwrap().is_empty());
}
