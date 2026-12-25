use std::sync::Arc;
use telefs_android_bridge::error::{BridgeError, ErrorCode};
use telefs_android_bridge::facade::{Drive, MAX_READ};
use telefs_android_bridge::runtime::Cancellation;
use telefs_core::catalog::{NodeKind, ROOT_ID};
use telefs_core::queue::JobState;
use telefs_core::storage::MemoryStorage;
use telefs_core::volume::{Volume, VolumeConfig};

struct Fx {
    _dir: tempfile::TempDir,
    volume: Volume<MemoryStorage>,
    drive: Drive<MemoryStorage>,
}

fn fx() -> Fx {
    let dir = tempfile::tempdir().unwrap();
    let config = VolumeConfig {
        disk_free_reserve_percent: 0,
        ..VolumeConfig::default()
    };
    let volume = Volume::open(dir.path(), Arc::new(MemoryStorage::new()), config).unwrap();
    Fx {
        _dir: dir,
        drive: Drive::new(volume.clone()),
        volume,
    }
}

fn code<T>(result: Result<T, BridgeError>) -> ErrorCode {
    match result {
        Ok(_) => panic!("expected an error"),
        Err(error) => error.code,
    }
}

#[test]
fn children_are_listed_in_pages() {
    let fx = fx();
    for name in ["c", "a", "b"] {
        fx.drive.mkdir(ROOT_ID, name).unwrap();
    }
    let names = |offset, limit| -> Vec<String> {
        let page = fx.drive.list_children(ROOT_ID, offset, limit).unwrap();
        page.into_iter().map(|n| n.name).collect()
    };
    assert_eq!(names(0, 2), ["a", "b"]);
    assert_eq!(names(2, 2), ["c"]);
    assert!(names(3, 2).is_empty());
    assert!(names(u32::MAX, u32::MAX).is_empty());
    assert_eq!(
        code(fx.drive.list_children(9999, 0, 10)),
        ErrorCode::NotFound
    );
}

#[tokio::test]
async fn a_created_file_is_written_synced_and_read_back_by_id() {
    let fx = fx();
    let folder = fx.drive.mkdir(ROOT_ID, "in").unwrap();
    let file = fx.drive.create_file(folder.id, "new.bin").unwrap();
    let id = file.stat().unwrap().id;
    file.write_at(0, b"hello world".to_vec(), &Cancellation::new())
        .await
        .unwrap();
    file.sync_local().unwrap();
    file.close().unwrap();

    let node = fx.drive.stat(id).unwrap();
    assert_eq!((node.kind, node.size), (NodeKind::File, 11));
    let file = fx.drive.open(id).unwrap();
    assert_eq!(
        file.read_at(6, 100, &Cancellation::new()).await.unwrap(),
        b"world"
    );
    assert_eq!(
        file.read_at(0, 5, &Cancellation::new()).await.unwrap(),
        b"hello"
    );
    assert!(
        file.read_at(11, 5, &Cancellation::new())
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn a_read_larger_than_the_limit_is_refused() {
    let fx = fx();
    let file = fx.drive.create_file(ROOT_ID, "a").unwrap();
    assert!(
        file.read_at(0, MAX_READ, &Cancellation::new())
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        code(file.read_at(0, MAX_READ + 1, &Cancellation::new()).await),
        ErrorCode::TooLarge
    );
}

#[tokio::test]
async fn closing_twice_is_fine_and_a_closed_file_cannot_be_used() {
    let fx = fx();
    let file = fx.drive.create_file(ROOT_ID, "a").unwrap();
    file.close().unwrap();
    file.close().unwrap();
    assert_eq!(
        code(file.read_at(0, 1, &Cancellation::new()).await),
        ErrorCode::BadHandle
    );
    assert_eq!(
        code(file.write_at(0, b"x".to_vec(), &Cancellation::new()).await),
        ErrorCode::BadHandle
    );
}

#[tokio::test]
async fn dropping_a_written_file_without_closing_it_holds_it_back() {
    let fx = fx();
    let file = fx.drive.create_file(ROOT_ID, "a").unwrap();
    file.write_at(0, b"x".to_vec(), &Cancellation::new())
        .await
        .unwrap();
    let state = || fx.volume.upload_state("/a").unwrap().unwrap().state;
    assert_eq!(state(), JobState::Staged);
    // Only an explicit close says the content is complete: a half copy must not be uploaded.
    drop(file);
    assert_eq!(state(), JobState::Unverified);
    assert_eq!(fx.volume.unverified().unwrap().len(), 1);
}

#[test]
fn rename_moves_without_replacing_and_delete_removes() {
    let fx = fx();
    let folder = fx.drive.mkdir(ROOT_ID, "docs").unwrap();
    let file = fx.drive.create_file(ROOT_ID, "a").unwrap().stat().unwrap();
    fx.drive.create_file(folder.id, "taken").unwrap();

    assert_eq!(
        code(fx.drive.rename(file.id, folder.id, "taken")),
        ErrorCode::AlreadyExists
    );
    let moved = fx.drive.rename(file.id, folder.id, "b").unwrap();
    assert_eq!((moved.id, moved.parent), (file.id, Some(folder.id)));

    assert_eq!(code(fx.drive.delete(folder.id)), ErrorCode::NotEmpty);
    fx.drive.delete(file.id).unwrap();
    assert_eq!(code(fx.drive.stat(file.id)), ErrorCode::NotFound);
    assert_eq!(code(fx.drive.open(file.id)), ErrorCode::NotFound);
}

#[test]
fn a_write_blocked_drive_refuses_changes() {
    let fx = fx();
    let folder = fx.drive.mkdir(ROOT_ID, "docs").unwrap();
    fx.volume.set_write_blocked(true);
    assert_eq!(code(fx.drive.mkdir(ROOT_ID, "x")), ErrorCode::ReadOnly);
    assert_eq!(
        code(fx.drive.create_file(ROOT_ID, "x")),
        ErrorCode::ReadOnly
    );
    assert_eq!(
        code(fx.drive.rename(folder.id, ROOT_ID, "y")),
        ErrorCode::ReadOnly
    );
    assert_eq!(code(fx.drive.delete(folder.id)), ErrorCode::ReadOnly);
}

#[tokio::test]
async fn deleting_a_folder_tree_takes_pending_uploads_and_open_files_with_it() {
    let fx = fx();
    let top = fx.drive.mkdir(ROOT_ID, "top").unwrap();
    let sub = fx.drive.mkdir(top.id, "sub").unwrap();
    fx.drive.mkdir(sub.id, "empty").unwrap();
    let keep = fx.drive.mkdir(ROOT_ID, "keep").unwrap();

    let queued = fx.drive.create_file(sub.id, "queued").unwrap();
    queued
        .write_at(0, b"x".to_vec(), &Cancellation::new())
        .await
        .unwrap();
    queued.close().unwrap();
    let open = fx.drive.create_file(top.id, "open").unwrap();
    open.write_at(0, b"y".to_vec(), &Cancellation::new())
        .await
        .unwrap();

    fx.drive.delete_tree(top.id, &Cancellation::new()).unwrap();

    for id in [top.id, sub.id] {
        assert_eq!(code(fx.drive.stat(id)), ErrorCode::NotFound);
    }
    let left = fx.drive.list_children(ROOT_ID, 0, 10).unwrap();
    assert_eq!(left, [keep]);
    assert!(fx.drive.uploads(0).unwrap().is_empty());
    assert_eq!(code(open.stat()), ErrorCode::NotFound);
    assert!(
        open.write_at(0, b"z".to_vec(), &Cancellation::new())
            .await
            .is_err()
    );
}

#[test]
fn a_cancelled_folder_delete_removes_nothing_and_the_root_is_never_deleted() {
    let fx = fx();
    let top = fx.drive.mkdir(ROOT_ID, "top").unwrap();
    let inner = fx.drive.mkdir(top.id, "inner").unwrap();

    let cancel = Cancellation::new();
    cancel.cancel();
    assert_eq!(
        code(fx.drive.delete_tree(top.id, &cancel)),
        ErrorCode::Cancelled
    );
    assert_eq!(
        code(fx.drive.delete_tree(ROOT_ID, &Cancellation::new())),
        ErrorCode::InvalidMove
    );
    assert!(fx.drive.stat(inner.id).is_ok());
}

#[test]
fn a_folder_delete_stops_at_what_cannot_be_deleted_and_keeps_the_rest() {
    let fx = fx();
    let top = fx.drive.mkdir(ROOT_ID, "top").unwrap();
    let first = fx.drive.mkdir(top.id, "a").unwrap();
    let last = fx.drive.mkdir(top.id, "z").unwrap();
    // A read-only view of remote files cannot be changed, as on the PC.
    fx.volume
        .replace_readonly_remote_view(top.id, "view", &[], &[])
        .unwrap();

    assert_eq!(
        code(fx.drive.delete_tree(top.id, &Cancellation::new())),
        ErrorCode::InvalidMove
    );
    assert_eq!(code(fx.drive.stat(first.id)), ErrorCode::NotFound);
    assert!(fx.drive.stat(last.id).is_ok());
    let names: Vec<String> = fx
        .drive
        .list_children(top.id, 0, 10)
        .unwrap()
        .into_iter()
        .map(|n| n.name)
        .collect();
    assert_eq!(names, ["view", "z"]);
}
