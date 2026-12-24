//! Node-id operations an Android DocumentsProvider needs: it keeps ids, never paths.

mod common;

use common::*;
use telefs_core::catalog::ROOT_ID;
use telefs_core::error::ErrorKind;
use telefs_core::volume::RemoteViewFile;

fn kind<T: std::fmt::Debug>(r: telefs_core::error::Result<T>) -> ErrorKind {
    r.unwrap_err().kind()
}

#[tokio::test]
async fn a_listed_file_is_opened_and_read_by_id_after_a_rename() {
    let fx = Fx::new(1024, 1 << 20);
    let data = pattern(3000);
    fx.vol.mkdir("/docs").unwrap();
    let h = fx.put_file("/docs/a.bin", &data).await;
    fx.vol.close(h).unwrap();
    fx.upload_all().await;

    let folder = fx.vol.list_id(ROOT_ID).unwrap().remove(0);
    let file = fx.vol.list_id(folder.id).unwrap().remove(0);
    fx.vol.rename("/docs", "/moved", false).unwrap();

    let h = fx.vol.open_id(file.id).unwrap();
    assert_eq!(fx.vol.fstat(h).unwrap().size, 3000);
    assert_eq!(fx.vol.read(h, 1000, 100).await.unwrap(), data[1000..1100]);
    assert_eq!(fx.vol.read(h, 2990, 100).await.unwrap(), data[2990..]);
    fx.vol.close(h).unwrap();
}

#[tokio::test]
async fn open_id_refuses_folders_and_missing_or_deleted_files() {
    let fx = Fx::new(1024, 1 << 20);
    assert_eq!(kind(fx.vol.open_id(ROOT_ID)), ErrorKind::IsADirectory);
    assert_eq!(kind(fx.vol.open_id(9999)), ErrorKind::NotFound);
    let h = fx.vol.create("/gone").unwrap();
    let id = fx.vol.node_id(h).unwrap();
    fx.vol.close(h).unwrap();
    fx.vol.delete("/gone").unwrap();
    assert_eq!(kind(fx.vol.open_id(id)), ErrorKind::NotFound);
}

#[tokio::test]
async fn a_file_created_in_a_folder_id_is_written_and_uploaded() {
    let fx = Fx::new(1024, 1 << 20);
    let folder = fx.vol.mkdir("/in").unwrap();
    let data = pattern(2500);

    let h = fx.vol.create_in(folder.id, "new.bin").unwrap();
    let id = fx.vol.node_id(h).unwrap();
    fx.vol.write(h, 0, &data).await.unwrap();
    fx.vol.flush(h).unwrap();
    fx.vol.close(h).unwrap();
    fx.upload_all().await;

    assert_eq!(fx.vol.stat("/in/new.bin").unwrap().id, id);
    let h = fx.vol.open_id(id).unwrap();
    assert_eq!(fx.vol.read(h, 0, 4000).await.unwrap(), data);
}

#[tokio::test]
async fn create_in_keeps_the_checks_of_create() {
    let fx = Fx::new(1024, 1 << 20);
    let h = fx.vol.create_in(ROOT_ID, "file").unwrap();
    let file = fx.vol.node_id(h).unwrap();
    assert_eq!(
        kind(fx.vol.create_in(ROOT_ID, "FILE")),
        ErrorKind::AlreadyExists
    );
    assert_eq!(
        kind(fx.vol.create_in(ROOT_ID, "a/b")),
        ErrorKind::InvalidName
    );
    assert_eq!(kind(fx.vol.create_in(file, "x")), ErrorKind::NotADirectory);
    assert_eq!(kind(fx.vol.create_in(9999, "x")), ErrorKind::NotFound);

    fx.vol
        .replace_readonly_remote_tree("/view", &[], &[] as &[RemoteViewFile])
        .unwrap();
    let view = fx.vol.stat("/view").unwrap();
    assert_eq!(kind(fx.vol.create_in(view.id, "x")), ErrorKind::InvalidMove);

    fx.vol.set_write_blocked(true);
    assert_eq!(kind(fx.vol.create_in(ROOT_ID, "x")), ErrorKind::ReadOnly);
}

#[tokio::test]
async fn a_folder_is_made_inside_a_folder_id() {
    let fx = Fx::new(1024, 1 << 20);
    let top = fx.vol.mkdir_in(ROOT_ID, "top").unwrap();
    let sub = fx.vol.mkdir_in(top.id, "sub").unwrap();
    assert_eq!(sub.parent, Some(top.id));
    assert_eq!(fx.vol.stat("/top/sub").unwrap().id, sub.id);
}

#[tokio::test]
async fn mkdir_in_keeps_the_checks_of_mkdir() {
    let fx = Fx::new(1024, 1 << 20);
    let h = fx.vol.create_in(ROOT_ID, "file").unwrap();
    let file = fx.vol.node_id(h).unwrap();
    let gone = fx.vol.mkdir_in(ROOT_ID, "gone").unwrap();
    fx.vol.delete("/gone").unwrap();
    assert_eq!(
        kind(fx.vol.mkdir_in(ROOT_ID, "FILE")),
        ErrorKind::AlreadyExists
    );
    assert_eq!(
        kind(fx.vol.mkdir_in(ROOT_ID, "a/b")),
        ErrorKind::InvalidName
    );
    assert_eq!(kind(fx.vol.mkdir_in(file, "x")), ErrorKind::NotADirectory);
    assert_eq!(kind(fx.vol.mkdir_in(gone.id, "x")), ErrorKind::NotFound);
    assert_eq!(kind(fx.vol.mkdir_in(9999, "x")), ErrorKind::NotFound);

    fx.vol
        .replace_readonly_remote_tree("/view", &[], &[] as &[RemoteViewFile])
        .unwrap();
    let view = fx.vol.stat("/view").unwrap();
    assert_eq!(kind(fx.vol.mkdir_in(view.id, "x")), ErrorKind::InvalidMove);

    fx.vol.set_write_blocked(true);
    assert_eq!(kind(fx.vol.mkdir_in(ROOT_ID, "x")), ErrorKind::ReadOnly);
}

#[tokio::test]
async fn a_node_is_renamed_and_moved_by_id() {
    let fx = Fx::new(1024, 1 << 20);
    let a = fx.vol.mkdir_in(ROOT_ID, "a").unwrap();
    let b = fx.vol.mkdir_in(ROOT_ID, "b").unwrap();
    let h = fx.vol.create_in(a.id, "old").unwrap();
    let file = fx.vol.node_id(h).unwrap();

    let moved = fx.vol.rename_id(file, b.id, "new", false).unwrap();
    assert_eq!(moved.id, file);
    assert_eq!(fx.vol.stat("/b/new").unwrap().id, file);
    assert_eq!(kind(fx.vol.stat("/a/old")), ErrorKind::NotFound);
}

#[tokio::test]
async fn rename_id_replaces_a_file_only_when_asked_and_forgets_it() {
    let fx = Fx::new(1024, 1 << 20);
    let h = fx.put_file("/old", &pattern(100)).await;
    let old = fx.vol.node_id(h).unwrap();
    fx.vol.close(h).unwrap();
    let h = fx.put_file("/new", &pattern(200)).await;
    let new = fx.vol.node_id(h).unwrap();
    fx.vol.close(h).unwrap();

    assert_eq!(
        kind(fx.vol.rename_id(new, ROOT_ID, "old", false)),
        ErrorKind::AlreadyExists
    );
    fx.vol.rename_id(new, ROOT_ID, "old", true).unwrap();
    assert_eq!(kind(fx.vol.stat_id(old)), ErrorKind::NotFound);
    assert_eq!(fx.vol.stat("/old").unwrap().id, new);
    let reports = fx.vol.run_uploads(2).await.unwrap();
    assert_eq!(reports.len(), 1, "{reports:?}");
}

#[tokio::test]
async fn rename_id_keeps_the_checks_of_rename() {
    let fx = Fx::new(1024, 1 << 20);
    let dir = fx.vol.mkdir_in(ROOT_ID, "dir").unwrap();
    let sub = fx.vol.mkdir_in(dir.id, "sub").unwrap();
    let h = fx.vol.create_in(ROOT_ID, "file").unwrap();
    let file = fx.vol.node_id(h).unwrap();
    let gone = fx.vol.mkdir_in(ROOT_ID, "gone").unwrap();
    fx.vol.delete("/gone").unwrap();
    fx.vol
        .replace_readonly_remote_tree("/view", &[], &[] as &[RemoteViewFile])
        .unwrap();
    let view = fx.vol.stat("/view").unwrap();
    let rename = |id, parent, name| kind(fx.vol.rename_id(id, parent, name, false));

    assert_eq!(rename(9999, ROOT_ID, "x"), ErrorKind::NotFound);
    assert_eq!(rename(gone.id, ROOT_ID, "x"), ErrorKind::NotFound);
    assert_eq!(rename(file, gone.id, "x"), ErrorKind::NotFound);
    assert_eq!(rename(dir.id, file, "x"), ErrorKind::NotADirectory);
    assert_eq!(rename(file, ROOT_ID, "a/b"), ErrorKind::InvalidName);
    assert_eq!(rename(ROOT_ID, dir.id, "x"), ErrorKind::InvalidMove);
    assert_eq!(rename(dir.id, sub.id, "x"), ErrorKind::InvalidMove);
    assert_eq!(rename(view.id, ROOT_ID, "x"), ErrorKind::InvalidMove);
    assert_eq!(rename(file, view.id, "x"), ErrorKind::InvalidMove);

    fx.vol.set_write_blocked(true);
    assert_eq!(rename(file, ROOT_ID, "x"), ErrorKind::ReadOnly);
}

#[tokio::test]
async fn a_node_is_deleted_by_id_and_its_upload_is_dropped() {
    let fx = Fx::new(1024, 1 << 20);
    let h = fx.put_file("/f", &pattern(100)).await;
    let id = fx.vol.node_id(h).unwrap();
    fx.vol.close(h).unwrap();

    fx.vol.delete_id(id).unwrap();
    assert_eq!(kind(fx.vol.stat_id(id)), ErrorKind::NotFound);
    let reports = fx.vol.run_uploads(2).await.unwrap();
    assert!(reports.is_empty(), "{reports:?}");
}

#[tokio::test]
async fn delete_id_keeps_the_checks_of_delete() {
    let fx = Fx::new(1024, 1 << 20);
    let dir = fx.vol.mkdir_in(ROOT_ID, "dir").unwrap();
    let sub = fx.vol.mkdir_in(dir.id, "sub").unwrap();
    fx.vol
        .replace_readonly_remote_tree("/view", &[], &[] as &[RemoteViewFile])
        .unwrap();
    let view = fx.vol.stat("/view").unwrap();

    assert_eq!(kind(fx.vol.delete_id(9999)), ErrorKind::NotFound);
    assert_eq!(kind(fx.vol.delete_id(ROOT_ID)), ErrorKind::InvalidMove);
    assert_eq!(kind(fx.vol.delete_id(dir.id)), ErrorKind::NotEmpty);
    assert_eq!(kind(fx.vol.delete_id(view.id)), ErrorKind::InvalidMove);

    fx.vol.set_write_blocked(true);
    assert_eq!(kind(fx.vol.delete_id(sub.id)), ErrorKind::ReadOnly);
    fx.vol.set_write_blocked(false);
    fx.vol.delete_id(sub.id).unwrap();
    assert_eq!(kind(fx.vol.delete_id(sub.id)), ErrorKind::NotFound);
}
