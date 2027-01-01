//! Recycle bin: a deleted file is kept in `/.Trash`, under its old path, until it expires.

mod common;

use common::*;
use std::time::Duration;
use telefs_core::storage::Op;
use telefs_core::volume::VersionRules;

const DAY_MS: i64 = 24 * 3600 * 1000;

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

async fn fx() -> Fx {
    let mut cfg = config(1024, 1 << 20);
    cfg.purge_grace = Duration::ZERO;
    let fx = Fx::with_config(cfg);
    fx.vol.set_trash_days(30).unwrap();
    fx.vol.mkdir("/docs").unwrap();
    let h = fx.put_file("/docs/a.txt", &pattern(700)).await;
    fx.vol.close(h).unwrap();
    fx.upload_all().await;
    fx
}

async fn content(fx: &Fx, path: &str) -> Vec<u8> {
    let h = fx.vol.open_file(path).unwrap();
    let data = fx.vol.read(h, 0, 4096).await.unwrap();
    fx.vol.close(h).unwrap();
    data.to_vec()
}

#[tokio::test]
async fn a_deleted_file_waits_in_the_trash_and_returns_without_an_upload() {
    let fx = fx().await;
    let puts = fx.storage.calls(Op::Put);
    fx.vol.delete("/docs/a.txt").unwrap();
    fx.vol.delete("/docs").unwrap();
    assert_eq!(fx.vol.purge_tombstones().unwrap(), 0);
    let trash = fx.vol.trash().unwrap();
    assert_eq!(trash.len(), 1);
    assert_eq!(trash[0].path, "/docs/a.txt");
    assert_eq!(content(&fx, "/.Trash/docs/a.txt").await, pattern(700));

    fx.vol.restore(trash[0].id).unwrap();
    assert_eq!(content(&fx, "/docs/a.txt").await, pattern(700));
    assert!(fx.vol.trash().unwrap().is_empty());
    assert!(fx.vol.stat("/.Trash/docs").is_err());
    assert_eq!(fx.storage.calls(Op::Put), puts);
}

#[tokio::test]
async fn restoring_never_overwrites_and_the_trash_keeps_both_namesakes() {
    let fx = fx().await;
    fx.vol.delete("/docs/a.txt").unwrap();
    let h = fx.put_file("/docs/a.txt", &pattern(10)).await;
    fx.vol.close(h).unwrap();
    fx.vol.delete("/docs/a.txt").unwrap();
    let h = fx.put_file("/docs/a.txt", &pattern(20)).await;
    fx.vol.close(h).unwrap();

    let trash = fx.vol.trash().unwrap();
    let mut paths: Vec<_> = trash.iter().map(|e| e.path.as_str()).collect();
    paths.sort();
    assert_eq!(paths, ["/docs/a (1).txt", "/docs/a.txt"]);
    let first = trash.iter().find(|e| e.size == 700).unwrap();
    fx.vol.restore(first.id).unwrap();
    assert_eq!(content(&fx, "/docs/a.txt").await, pattern(20));
    assert_eq!(content(&fx, "/docs/a (1).txt").await, pattern(700));
}

#[tokio::test]
async fn deleting_inside_the_trash_is_for_good() {
    let fx = fx().await;
    fx.vol.delete("/docs/a.txt").unwrap();
    fx.vol.delete("/.Trash/docs/a.txt").unwrap();
    assert!(fx.vol.trash().unwrap().is_empty());
    assert_eq!(fx.vol.purge_tombstones().unwrap(), 1);
}

#[tokio::test]
async fn emptying_the_trash_releases_its_parts() {
    let fx = fx().await;
    fx.vol.delete("/docs/a.txt").unwrap();
    assert_eq!(fx.vol.empty_trash().unwrap(), 1);
    assert!(fx.vol.trash().unwrap().is_empty());
    assert_eq!(fx.vol.purge_tombstones().unwrap(), 1);
}

#[tokio::test]
async fn the_trash_expires_after_the_retention() {
    let fx = fx().await;
    fx.vol.delete("/docs/a.txt").unwrap();
    assert_eq!(fx.vol.expire_trash(now_ms() + 29 * DAY_MS).unwrap(), 0);
    assert_eq!(fx.vol.trash().unwrap().len(), 1);
    assert_eq!(fx.vol.expire_trash(now_ms() + 31 * DAY_MS).unwrap(), 1);
    assert!(fx.vol.trash().unwrap().is_empty());
}

#[tokio::test]
async fn a_file_deleted_before_its_upload_is_not_lost() {
    let fx = fx().await;
    let h = fx.put_file("/new", &pattern(300)).await;
    fx.vol.close(h).unwrap();
    fx.vol.delete("/new").unwrap();
    // unconfirmed data does not expire, however old
    assert_eq!(fx.vol.expire_trash(now_ms() + 31 * DAY_MS).unwrap(), 0);
    fx.upload_all().await;
    let id = fx.vol.trash().unwrap()[0].id;
    fx.vol.restore(id).unwrap();
    assert_eq!(content(&fx, "/new").await, pattern(300));
}

#[tokio::test]
async fn without_the_trash_a_delete_is_final() {
    let fx = fx().await;
    fx.vol.set_trash_days(0).unwrap();
    fx.vol.delete("/docs/a.txt").unwrap();
    assert!(fx.vol.trash().unwrap().is_empty());
    assert!(fx.vol.stat("/.Trash").is_err());
    assert_eq!(fx.vol.purge_tombstones().unwrap(), 1);
}

#[tokio::test]
async fn the_apps_default_does_not_override_the_persons_choice() {
    let fx = Fx::new(1024, 1 << 20);
    fx.vol.default_trash_days(30).unwrap();
    let h = fx.put_file("/a", &pattern(10)).await;
    fx.vol.close(h).unwrap();
    fx.vol.delete("/a").unwrap();
    assert_eq!(fx.vol.trash().unwrap().len(), 1);
    fx.vol.set_trash_days(0).unwrap();
    fx.vol.default_trash_days(30).unwrap();
    let h = fx.put_file("/b", &pattern(10)).await;
    fx.vol.close(h).unwrap();
    fx.vol.delete("/b").unwrap();
    assert_eq!(fx.vol.trash().unwrap().len(), 1);
}

#[tokio::test]
async fn identical_content_is_not_uploaded_again_and_purging_one_copy_spares_the_other() {
    let fx = fx().await;
    let puts = fx.storage.calls(Op::Put);
    let h = fx.put_file("/copy", &pattern(700)).await;
    fx.vol.close(h).unwrap();
    fx.upload_all().await;
    assert_eq!(fx.storage.calls(Op::Put), puts);

    fx.vol.delete("/docs/a.txt").unwrap();
    assert_eq!(fx.vol.empty_trash().unwrap(), 1);
    fx.vol.purge_tombstones().unwrap();
    fx.vol.process_deletions(100).await.unwrap();
    assert_eq!(fx.storage.calls(Op::Delete), 0);
    assert_eq!(content(&fx, "/copy").await, pattern(700));
}

#[tokio::test]
async fn a_trash_folder_that_was_already_there_never_expires() {
    let fx = fx().await;
    fx.vol.mkdir("/.Trash").unwrap();
    let h = fx.put_file("/.Trash/mine.txt", &pattern(50)).await;
    fx.vol.close(h).unwrap();
    fx.upload_all().await;
    fx.vol.delete("/docs/a.txt").unwrap();

    assert_eq!(fx.vol.expire_trash(now_ms()).unwrap(), 0);
    assert_eq!(fx.vol.expire_trash(now_ms() + 31 * DAY_MS).unwrap(), 1);
    assert_eq!(content(&fx, "/.Trash/mine.txt").await, pattern(50));
    assert!(fx.vol.stat("/.Trash/docs/a.txt").is_err());
}

#[tokio::test]
async fn a_copy_cancelled_part_way_is_not_kept() {
    let fx = fx().await;
    let puts = fx.storage.calls(Op::Put);
    // Explorer sets the length first, and cancels by deleting while its handle is still open
    let h = fx.vol.create("/half").unwrap();
    fx.vol.truncate(h, 3000).await.unwrap();
    fx.vol.write(h, 0, &pattern(700)).await.unwrap();
    fx.vol.delete("/half").unwrap();
    let _ = fx.vol.close(h);
    fx.upload_all().await;
    assert!(fx.vol.trash().unwrap().is_empty());
    assert!(fx.vol.stat("/.Trash/half").is_err());
    assert_eq!(fx.storage.calls(Op::Put), puts);
}

/// The person's own file holds the name, so the recycle bin is made next to it.
async fn fx_with_a_file_named_trash() -> Fx {
    let fx = fx().await;
    let h = fx.put_file("/.Trash", &pattern(50)).await;
    fx.vol.close(h).unwrap();
    fx.upload_all().await;
    fx.vol.delete("/docs/a.txt").unwrap();
    fx
}

#[tokio::test]
async fn a_file_named_like_the_trash_leaves_the_recycle_bin_working() {
    let fx = fx_with_a_file_named_trash().await;
    let trash = fx.vol.trash().unwrap();
    assert_eq!(trash.len(), 1);
    assert_eq!(trash[0].path, "/docs/a.txt");
    assert_eq!(content(&fx, "/.Trash").await, pattern(50));
    assert_eq!(fx.vol.expire_trash(now_ms() + 31 * DAY_MS).unwrap(), 1);
    assert!(fx.vol.stat("/.Trash (1)/docs/a.txt").is_err());
}

#[tokio::test]
async fn the_trash_made_next_to_a_file_stays_the_trash_once_the_file_is_gone() {
    let fx = fx_with_a_file_named_trash().await;
    fx.vol.delete("/.Trash").unwrap();
    assert_eq!(fx.vol.trash().unwrap().len(), 2);
    fx.vol.delete("/.Trash (1)/docs/a.txt").unwrap();
    assert_eq!(fx.vol.trash().unwrap().len(), 1);
    assert_eq!(fx.vol.expire_trash(now_ms() + 31 * DAY_MS).unwrap(), 1);
}

#[tokio::test]
async fn the_trash_folder_can_be_kept_out_of_the_drive() {
    let fx = fx().await;
    let data = tempfile::tempdir().unwrap();
    let hide = data.path().join("hide-trash-folder");
    fx.vol.set_trash_hidden_file(hide.clone());
    fx.vol.delete("/docs/a.txt").unwrap();
    let root = fx.vol.open_dir("/").unwrap();
    let listed = || {
        let children = fx.vol.drive_list_handle(root).unwrap();
        children.iter().any(|n| n.name == ".Trash")
    };
    assert!(listed(), "shown by default");

    std::fs::write(&hide, []).unwrap();
    assert!(!listed());
    assert!(fx.vol.drive_lookup_handle(root, ".trash").is_err());
    assert!(fx.vol.drive_stat("\\.TRASH").is_err());
    assert!(fx.vol.drive_stat("/.Trash/docs/a.txt").is_err());
    assert!(fx.vol.drive_stat("/docs").is_ok());
    // the app's recycle bin does not change
    assert_eq!(fx.vol.trash().unwrap().len(), 1);

    std::fs::remove_file(&hide).unwrap();
    assert!(listed(), "shown again at once");
    assert!(fx.vol.drive_stat("/.Trash/docs/a.txt").is_ok());
}

#[tokio::test]
async fn the_versions_folder_can_be_kept_out_of_the_drive() {
    let fx = fx().await;
    let data = tempfile::tempdir().unwrap();
    // both switches are files of the same data folder
    fx.vol
        .set_trash_hidden_file(data.path().join("hide-trash-folder"));
    let hide = data.path().join("hide-versions-folder");
    // the person's own folder with that name, which ours then steps aside from
    fx.vol.mkdir("/.Versions").unwrap();
    fx.vol
        .set_version_rules(&VersionRules {
            on: true,
            minutes_apart: 0,
            ..VersionRules::default()
        })
        .unwrap();
    let h = fx.vol.open_file("/docs/a.txt").unwrap();
    fx.vol.write(h, 0, b"changed").await.unwrap();
    fx.vol.close(h).unwrap();
    fx.upload_all().await;
    assert_eq!(fx.vol.all_versions().unwrap().len(), 1);

    let root = fx.vol.open_dir("/").unwrap();
    let listed = |name: &str| {
        let children = fx.vol.drive_list_handle(root).unwrap();
        children.iter().any(|n| n.name == name)
    };
    assert!(listed(".Versions (1)"), "shown by default");

    std::fs::write(&hide, []).unwrap();
    assert!(!listed(".Versions (1)"));
    assert!(fx.vol.drive_lookup_handle(root, ".versions (1)").is_err());
    assert!(fx.vol.drive_stat("\\.VERSIONS (1)").is_err());
    assert!(listed(".Versions"), "a folder of the person's own stays");
    assert!(fx.vol.drive_stat("/.Versions").is_ok());
    // the app's list does not change
    assert_eq!(fx.vol.all_versions().unwrap().len(), 1);

    std::fs::remove_file(&hide).unwrap();
    assert!(listed(".Versions (1)"), "shown again at once");
}
