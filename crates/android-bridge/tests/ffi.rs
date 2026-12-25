//! The surface the generated Kotlin bindings call, run on the host over the in-memory storage.

use std::sync::Arc;
use telefs_android_bridge::facade;
use telefs_android_bridge::ffi::{
    BridgeError, Cancellation, Drive, NodeKind, bridge_version, probe_error,
};
use telefs_core::catalog::ROOT_ID;
use telefs_core::storage::MemoryStorage;
use telefs_core::volume::{Volume, VolumeConfig};

fn drive(dir: &std::path::Path) -> Arc<Drive> {
    let config = VolumeConfig {
        disk_free_reserve_percent: 0,
        ..VolumeConfig::default()
    };
    let volume = Volume::open(dir, Arc::new(MemoryStorage::new()), config).unwrap();
    Drive::wrap(facade::Drive::new(volume))
}

fn code<T>(result: Result<T, BridgeError>) -> String {
    match result {
        Ok(_) => panic!("expected an error"),
        Err(BridgeError::Failed { code, .. }) => code,
    }
}

#[test]
fn the_version_is_the_crate_version() {
    assert_eq!(bridge_version(), env!("CARGO_PKG_VERSION"));
}

#[tokio::test]
async fn a_file_is_created_written_listed_and_read_through_the_exported_objects() {
    let dir = tempfile::tempdir().unwrap();
    let drive = drive(dir.path());
    let folder = drive.mkdir(ROOT_ID, "in".into()).unwrap();
    assert_eq!(
        (folder.kind, folder.parent),
        (NodeKind::Folder, Some(ROOT_ID))
    );

    let cancel = Cancellation::new();
    let file = drive.create_file(folder.id, "a".into()).unwrap();
    file.write_at(0, b"hello".to_vec(), cancel.clone())
        .await
        .unwrap();
    file.truncate(4, cancel.clone()).await.unwrap();
    file.sync_local().unwrap();
    let id = file.stat().unwrap().id;
    file.close_file().unwrap();
    file.close_file().unwrap();

    let node = drive.stat(id).unwrap();
    assert_eq!((node.name.as_str(), node.size), ("a", 4));
    assert_eq!(node.kind, NodeKind::File);
    assert_eq!(drive.list_children(folder.id, 0, 10).unwrap(), [node]);

    let file = drive.open(id).unwrap();
    assert_eq!(file.read_at(1, 100, cancel.clone()).await.unwrap(), b"ell");
    cancel.cancel();
    assert_eq!(code(file.read_at(0, 1, cancel).await), "cancelled");

    let renamed = drive.rename(id, ROOT_ID, "b".into()).unwrap();
    assert_eq!(renamed.parent, Some(ROOT_ID));
    drive.delete(id).unwrap();
    assert_eq!(code(drive.stat(id)), "not_found");
}

#[test]
fn probe_error_reports_not_found() {
    assert_eq!(code(probe_error()), "not_found");
}
