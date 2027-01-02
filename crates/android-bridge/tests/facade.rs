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

/// Deletes a tree while `moved` is moved to another folder, right as the first entry is deleted.
fn delete_tree_moving(fx: &Fx, top: u64, moved: u64, keep: u64) {
    // A trigger runs inside the walk's first delete: after the listing, before the next step.
    rusqlite::Connection::open(fx._dir.path().join("catalog.db"))
        .unwrap()
        .execute_batch(&format!(
            "CREATE TRIGGER move_away AFTER UPDATE OF deleted ON nodes WHEN OLD.name = 'a'
             BEGIN UPDATE nodes SET parent = {keep} WHERE id = {moved}; END"
        ))
        .unwrap();
    fx.drive.delete_tree(top, &Cancellation::new()).unwrap();
}

#[test]
fn a_folder_delete_spares_what_was_moved_out_of_it_meanwhile() {
    // a file already listed, a folder not yet listed, and a folder in the middle of the walk
    for (folder, first) in [(false, "a"), (true, "a"), (true, "x/a")] {
        let fx = fx();
        let top = fx.drive.mkdir(ROOT_ID, "top").unwrap();
        let keep = fx.drive.mkdir(ROOT_ID, "keep").unwrap();
        let x = if folder {
            fx.drive.mkdir(top.id, "x").unwrap()
        } else {
            let file = fx.drive.create_file(top.id, "x").unwrap();
            let node = file.stat().unwrap();
            file.close().unwrap();
            node
        };
        let inner = folder.then(|| fx.drive.mkdir(x.id, "z").unwrap());
        let parent = if first == "a" { top.id } else { x.id };
        fx.drive.mkdir(parent, "a").unwrap();

        delete_tree_moving(&fx, top.id, x.id, keep.id);

        assert_eq!(code(fx.drive.stat(top.id)), ErrorCode::NotFound);
        assert_eq!(fx.drive.stat(x.id).unwrap().parent, Some(keep.id));
        if let Some(inner) = inner {
            assert!(fx.drive.stat(inner.id).is_ok(), "{first}");
        }
    }
}

/// Deleting on the phone is the same as on the PC: the file waits in the recycle bin.
#[tokio::test]
async fn a_file_deleted_on_an_opened_drive_waits_in_the_recycle_bin() {
    let dir = tempfile::tempdir().unwrap();
    let config = VolumeConfig {
        disk_free_reserve_percent: 0,
        ..VolumeConfig::default()
    };
    let drive =
        Drive::open_drive(dir.path(), Arc::new(MemoryStorage::new()), config, None).unwrap();
    let file = drive.create_file(ROOT_ID, "doc.txt").unwrap();
    let id = file.stat().unwrap().id;
    file.write_at(0, b"keep me".to_vec(), &Cancellation::new())
        .await
        .unwrap();
    file.close().unwrap();

    drive.delete(id).unwrap();

    let root = drive.list_children(ROOT_ID, 0, 10).unwrap();
    let names: Vec<_> = root.into_iter().map(|n| n.name).collect();
    assert_eq!(names, [".Trash"]);
}

async fn opened_with_a_deleted_file() -> (tempfile::TempDir, Drive<MemoryStorage>, u64) {
    let dir = tempfile::tempdir().unwrap();
    let config = VolumeConfig {
        disk_free_reserve_percent: 0,
        ..VolumeConfig::default()
    };
    let drive =
        Drive::open_drive(dir.path(), Arc::new(MemoryStorage::new()), config, None).unwrap();
    let file = drive.create_file(ROOT_ID, "doc.txt").unwrap();
    let id = file.stat().unwrap().id;
    file.write_at(0, b"keep me".to_vec(), &Cancellation::new())
        .await
        .unwrap();
    file.close().unwrap();
    drive.delete(id).unwrap();
    (dir, drive, id)
}

#[tokio::test]
async fn a_file_is_restored_from_the_recycle_bin_without_overwriting() {
    let (_dir, drive, id) = opened_with_a_deleted_file().await;
    let listed = drive.trash().unwrap();
    assert_eq!((listed[0].id, listed[0].path.as_str()), (id, "/doc.txt"));
    drive
        .create_file(ROOT_ID, "doc.txt")
        .unwrap()
        .close()
        .unwrap();

    let restored = drive.restore(id).unwrap();

    assert_eq!(restored.name, "doc (1).txt");
    assert!(drive.trash().unwrap().is_empty());
}

/// The bin numbers its own folder when it already holds a file of that name.
#[tokio::test]
async fn a_file_is_restored_to_its_folder_although_the_bin_had_to_number_it() {
    let (_dir, drive, _) = opened_with_a_deleted_file().await;
    // The bin holds the file /doc.txt; now a folder of that name loses a file.
    let folder = drive.mkdir(ROOT_ID, "doc.txt").unwrap();
    let file = drive.create_file(folder.id, "inner").unwrap();
    let id = file.stat().unwrap().id;
    file.write_at(0, b"keep me".to_vec(), &Cancellation::new())
        .await
        .unwrap();
    file.close().unwrap();
    drive.delete(id).unwrap();
    let listed = drive.trash().unwrap();
    let path = &listed.iter().find(|entry| entry.id == id).unwrap().path;
    assert_eq!(path, "/doc.txt/inner");

    let restored = drive.restore(id).unwrap();

    assert_eq!(restored.parent, Some(folder.id));
}

#[tokio::test]
async fn emptying_the_recycle_bin_deletes_for_good() {
    let (_dir, drive, id) = opened_with_a_deleted_file().await;

    assert_eq!(drive.empty_trash().unwrap(), 1);

    assert_eq!(code(drive.stat(id)), ErrorCode::NotFound);
}

#[tokio::test]
async fn a_file_leaves_the_recycle_bin_after_thirty_days_once_it_was_sent() {
    let (_dir, drive, _) = opened_with_a_deleted_file().await;
    let deleted = drive.trash().unwrap()[0].deleted_ms;
    const DAY: i64 = 24 * 3600 * 1000;
    // Never sent, it is the only copy: it stays however old.
    assert_eq!(drive.expire_trash(deleted + 31 * DAY).unwrap(), 0);
    drive
        .run_uploads(|| true, &Cancellation::new())
        .await
        .unwrap();

    assert_eq!(drive.expire_trash(deleted + 29 * DAY).unwrap(), 0);
    assert_eq!(drive.expire_trash(deleted + 31 * DAY).unwrap(), 1);
}

#[tokio::test]
async fn a_purged_file_is_not_kept() {
    let (_dir, drive, _) = opened_with_a_deleted_file().await;
    let file = drive.create_file(ROOT_ID, "half.bin").unwrap();
    let id = file.stat().unwrap().id;
    file.write_at(0, b"half".to_vec(), &Cancellation::new())
        .await
        .unwrap();
    file.close().unwrap();

    drive.purge(id).unwrap();

    assert_eq!(code(drive.stat(id)), ErrorCode::NotFound);
    assert_eq!(drive.trash().unwrap().len(), 1);
}
