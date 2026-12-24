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
