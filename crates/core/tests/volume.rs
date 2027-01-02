mod common;

use common::*;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use telefs_core::error::ErrorKind;
use telefs_core::error::StorageError;
use telefs_core::queue::JobState;
use telefs_core::storage::{Fault, MemoryStorage, Op, RemoteRef, RemoteStorage, UploadId};
use telefs_core::volume::{RemoteViewFile, UploadOutcome, Volume};
use tokio::io::{AsyncRead, AsyncReadExt};

fn kind<T: std::fmt::Debug>(r: telefs_core::error::Result<T>) -> ErrorKind {
    r.unwrap_err().kind()
}

#[tokio::test]
async fn remote_view_files_stream_without_upload_and_refuse_mutation() {
    let fx = Fx::new(1024, 1 << 20);
    let bytes = b"stored in Telegram already";
    let remote = fx
        .storage
        .put_part(bytes.len() as u64, std::io::Cursor::new(bytes.to_vec()))
        .await
        .unwrap();
    let puts_before_view = fx.storage.calls(Op::Put);

    fx.vol
        .replace_readonly_remote_tree(
            "/Canais/Archive",
            &["Photos".into(), "Documents".into()],
            &[RemoteViewFile {
                path: "Documents/notes.txt".into(),
                size: bytes.len() as u64,
                remote: remote.clone(),
            }],
        )
        .unwrap();

    let file = fx.vol.stat("/Canais/Archive/Documents/notes.txt").unwrap();
    assert!(file.readonly);
    let handle = fx
        .vol
        .open_file("/Canais/Archive/Documents/notes.txt")
        .unwrap();
    assert_eq!(fx.vol.read(handle, 0, 100).await.unwrap(), bytes);
    assert_eq!(fx.storage.calls(Op::Get), 1, "the read streams on demand");
    assert_eq!(
        fx.storage.calls(Op::Put),
        puts_before_view,
        "view creation never uploads"
    );

    assert_eq!(
        kind(fx.vol.create("/Canais/Archive/Documents/new.txt")),
        ErrorKind::InvalidMove
    );
    assert_eq!(
        kind(fx.vol.write(handle, 0, b"changed").await),
        ErrorKind::InvalidMove
    );
    assert_eq!(
        kind(
            fx.vol
                .rename("/Canais/Archive/Documents/notes.txt", "/renamed.txt", false)
        ),
        ErrorKind::InvalidMove
    );
    assert_eq!(
        kind(fx.vol.delete("/Canais/Archive/Documents/notes.txt")),
        ErrorKind::InvalidMove
    );
    assert_eq!(
        kind(fx.vol.delete("/Canais/Archive")),
        ErrorKind::InvalidMove
    );

    fx.vol
        .remove_readonly_remote_tree("/Canais/Archive")
        .unwrap();
    assert_eq!(kind(fx.vol.stat("/Canais/Archive")), ErrorKind::NotFound);
    assert!(
        fx.storage.contains(&remote),
        "removing an import never deletes its Telegram file"
    );
}

#[tokio::test]
async fn a_remote_view_refuses_new_timestamps() {
    let fx = Fx::new(1024, 1 << 20);
    fx.vol
        .replace_readonly_remote_tree(
            "/Archive",
            &[],
            &[RemoteViewFile {
                path: "notes.txt".into(),
                size: 4,
                remote: RemoteRef("tg-dialog1:1:1".into()),
            }],
        )
        .unwrap();
    for handle in [
        fx.vol.open_file("/Archive/notes.txt").unwrap(),
        fx.vol.open_dir("/Archive").unwrap(),
    ] {
        let before = fx.vol.fstat(handle).unwrap();
        assert_eq!(
            kind(fx.vol.set_times(handle, Some(1), Some(2), Some(3))),
            ErrorKind::InvalidMove
        );
        assert_eq!(fx.vol.fstat(handle).unwrap(), before);
    }
}

#[tokio::test]
async fn a_refresh_to_another_document_never_feeds_it_to_an_open_handle() {
    let fx = Fx::new(1024, 1 << 20);
    let mut remotes = Vec::new();
    for bytes in [b"AAAAAAAA", b"BBBBBBBB"] {
        let remote = fx
            .storage
            .put_part(8, std::io::Cursor::new(bytes.to_vec()))
            .await
            .unwrap();
        remotes.push(remote);
    }
    let refresh = |remote: &RemoteRef| {
        fx.vol
            .replace_readonly_remote_tree(
                "/Archive",
                &[],
                &[RemoteViewFile {
                    path: "notes.txt".into(),
                    size: 8,
                    remote: remote.clone(),
                }],
            )
            .unwrap();
    };

    refresh(&remotes[0]);
    let old = fx.vol.open_file("/Archive/notes.txt").unwrap();
    assert_eq!(fx.vol.read(old, 0, 4).await.unwrap(), b"AAAA");
    let first = fx.vol.stat("/Archive/notes.txt").unwrap().id;

    // an unchanged document keeps its node and its handles
    refresh(&remotes[0]);
    assert_eq!(fx.vol.stat("/Archive/notes.txt").unwrap().id, first);
    assert_eq!(fx.vol.read(old, 4, 4).await.unwrap(), b"AAAA");

    refresh(&remotes[1]);
    assert_eq!(kind(fx.vol.read(old, 4, 4).await), ErrorKind::NotFound);
    assert_ne!(fx.vol.stat("/Archive/notes.txt").unwrap().id, first);
    let new = fx.vol.open_file("/Archive/notes.txt").unwrap();
    assert_eq!(fx.vol.read(new, 0, 8).await.unwrap(), b"BBBBBBBB");
}

#[tokio::test]
async fn deleting_a_parent_detaches_remote_views_without_deleting_the_remote_file() {
    let fx = Fx::new(1024, 1 << 20);
    let bytes = b"kept in the selected Telegram channel";
    let remote = fx
        .storage
        .put_part(bytes.len() as u64, std::io::Cursor::new(bytes.to_vec()))
        .await
        .unwrap();
    fx.vol.mkdir("/Archive").unwrap();
    fx.vol
        .replace_readonly_remote_tree(
            "/Archive/Telegram",
            &["Documents".into()],
            &[RemoteViewFile {
                path: "Documents/notes.txt".into(),
                size: bytes.len() as u64,
                remote: remote.clone(),
            }],
        )
        .unwrap();

    fx.vol.delete("/Archive").unwrap();
    assert_eq!(kind(fx.vol.stat("/Archive")), ErrorKind::NotFound);
    assert!(fx.storage.contains(&remote));
}

#[tokio::test]
async fn the_readonly_attribute_alone_does_not_make_a_remote_view() {
    let fx = Fx::new(1024, 1 << 20);
    let v = &fx.vol;
    v.mkdir("/docs").unwrap();
    let dir = v.open_dir("/docs").unwrap();
    v.set_readonly(dir, true).unwrap();
    let h = v.create("/docs/a.txt").unwrap();
    // a file may be created with the attribute already set and filled afterwards
    v.set_readonly(h, true).unwrap();
    v.write(h, 0, b"hello").await.unwrap();
    v.truncate(h, 4).await.unwrap();
    assert_eq!(v.read(h, 0, 10).await.unwrap(), b"hell");
    v.close(h).unwrap();
    v.mkdir("/docs/sub").unwrap();
    v.rename("/docs/a.txt", "/docs/b.txt", false).unwrap();
    v.delete("/docs/b.txt").unwrap();
    v.delete("/docs/sub").unwrap();
    v.delete("/docs").unwrap();
}

// ---------- namespace and handles ----------

#[tokio::test]
async fn crud_roundtrip_through_handles() {
    let fx = Fx::new(1024, 1 << 20);
    let v = &fx.vol;
    v.mkdir("/docs").unwrap();
    let h = v.create("/docs/a.txt").unwrap();
    v.write(h, 0, b"hello").await.unwrap();
    v.write(h, 5, b" world").await.unwrap();
    assert_eq!(v.read(h, 0, 100).await.unwrap(), b"hello world");
    assert_eq!(v.read(h, 6, 5).await.unwrap(), b"world");
    assert_eq!(v.read(h, 11, 5).await.unwrap(), b"");
    assert_eq!(v.read(h, 99, 5).await.unwrap(), b"");
    assert_eq!(v.stat("/DOCS/A.TXT").unwrap().size, 11);
    assert_eq!(v.list("/docs").unwrap()[0].name, "a.txt");
    v.close(h).unwrap();
    assert_eq!(kind(v.read(h, 0, 1).await), ErrorKind::BadHandle);
    let h2 = v.open_file("/docs/a.txt").unwrap();
    assert_eq!(v.read(h2, 0, 5).await.unwrap(), b"hello");
}

#[test]
fn close_unregisters_handle_even_when_cache_lookup_fails() {
    let fx = Fx::new(1024, 1 << 20);
    let handle = fx.vol.create("/cache-error.txt").unwrap();
    let db = rusqlite::Connection::open(fx.root().join("catalog.db")).unwrap();
    db.execute_batch("DROP TABLE cache_entries;").unwrap();
    drop(db);

    assert!(fx.vol.close(handle).is_err());
    assert!(
        fx.vol.fstat(handle).is_err(),
        "the failed cache lookup must not leave the handle registered"
    );
}

#[tokio::test]
async fn names_collide_by_case_and_reserved_names_are_rejected() {
    let fx = Fx::new(1024, 1 << 20);
    let v = &fx.vol;
    v.create("/Report.txt").unwrap();
    assert_eq!(kind(v.create("/report.TXT")), ErrorKind::AlreadyExists);
    assert_eq!(kind(v.mkdir("/REPORT.txt")), ErrorKind::AlreadyExists);
    assert_eq!(kind(v.create("/nul.txt")), ErrorKind::InvalidName);
    assert_eq!(kind(v.mkdir("/a/../b")), ErrorKind::InvalidName);
    assert_eq!(kind(v.create("/missing/x")), ErrorKind::NotFound);
    assert_eq!(kind(v.open_file("/missing")), ErrorKind::NotFound);
    v.mkdir("/d").unwrap();
    assert_eq!(kind(v.open_file("/d")), ErrorKind::IsADirectory);
    assert_eq!(kind(v.list("/Report.txt")), ErrorKind::NotADirectory);
}

#[tokio::test]
async fn rename_delete_and_open_handles() {
    let fx = Fx::new(1024, 1 << 20);
    let v = &fx.vol;
    v.mkdir("/a").unwrap();
    v.mkdir("/a/b").unwrap();
    let h = v.create("/f").unwrap();
    v.write(h, 0, b"data").await.unwrap();
    v.rename("/f", "/a/b/g", false).unwrap();
    assert_eq!(
        v.read(h, 0, 4).await.unwrap(),
        b"data",
        "handle follows the node"
    );
    assert_eq!(
        v.rename("/a", "/a/b/a", false).unwrap_err().kind(),
        ErrorKind::InvalidMove
    );
    assert_eq!(kind(v.delete("/a")), ErrorKind::NotEmpty);
    let other = v.create("/other").unwrap();
    v.write(other, 0, b"zzz").await.unwrap();
    assert_eq!(
        kind(v.rename("/other", "/a/b/g", false)),
        ErrorKind::AlreadyExists
    );
    v.rename("/other", "/a/b/G", true).unwrap();
    assert_eq!(
        kind(v.read(h, 0, 4).await),
        ErrorKind::NotFound,
        "replaced file is gone"
    );
    assert_eq!(v.read(other, 0, 3).await.unwrap(), b"zzz");
    v.delete("/a/b/G").unwrap();
    assert_eq!(kind(v.read(other, 0, 3).await), ErrorKind::NotFound);
    v.delete("/a/b").unwrap();
    v.delete("/a").unwrap();
    assert!(v.list("/").unwrap().is_empty());
}

#[tokio::test]
async fn several_handles_see_each_others_writes_and_truncate_works() {
    let fx = Fx::new(1024, 1 << 20);
    let v = &fx.vol;
    let h1 = v.create("/f").unwrap();
    let h2 = v.open_file("/f").unwrap();
    v.write(h1, 0, b"abcdef").await.unwrap();
    v.write(h2, 2, b"XY").await.unwrap();
    assert_eq!(v.read(h1, 0, 6).await.unwrap(), b"abXYef");
    v.truncate(h2, 3).await.unwrap();
    assert_eq!(v.fstat(h1).unwrap().size, 3);
    assert_eq!(v.read(h1, 0, 10).await.unwrap(), b"abX");
    v.truncate(h1, 6).await.unwrap();
    assert_eq!(v.read(h2, 0, 10).await.unwrap(), b"abX\0\0\0");
    v.truncate(h1, 0).await.unwrap();
    v.write(h1, 0, b"new").await.unwrap();
    assert_eq!(v.read(h2, 0, 10).await.unwrap(), b"new");
}

// ---------- upload, parts, verification ----------

#[tokio::test]
async fn upload_publishes_a_version_and_marks_data_clean() {
    let fx = Fx::new(1024, 1 << 20);
    let h = fx.put_file("/a.bin", b"payload").await;
    let s = fx.vol.stats().unwrap();
    assert_eq!(
        (
            s.queue.queued,
            s.queue.pending_bytes,
            s.queue.confirmed_bytes
        ),
        (1, 7, 0)
    );
    assert_eq!(
        fx.vol.stat("/a.bin").unwrap().version,
        0,
        "nothing is published before the upload"
    );
    fx.upload_all().await;
    let s = fx.vol.stats().unwrap();
    assert_eq!(
        (
            s.queue.queued,
            s.queue.pending_bytes,
            s.queue.confirmed_bytes
        ),
        (0, 0, 7)
    );
    assert_eq!((s.cache.dirty_bytes, s.cache.used), (0, 7));
    assert_eq!(fx.vol.stat("/a.bin").unwrap().version, 1);
    assert_eq!(fx.storage.part_count(), 1);
    assert_eq!(
        fx.vol.upload_state("/a.bin").unwrap().unwrap().state,
        JobState::RemoteConfirmed
    );
    assert_eq!(fx.vol.read(h, 0, 7).await.unwrap(), b"payload");
}

#[tokio::test]
async fn large_file_is_streamed_in_parts_and_read_back_by_range_from_remote() {
    let mut fx = Fx::new(1024, 1 << 20);
    let data = pattern(10_000);
    fx.put_file("/big", &data).await;
    fx.upload_all().await;
    assert_eq!(fx.storage.part_count(), 10);
    assert_eq!(fx.storage.stored_bytes(), 10_000);
    fx.reopen_with_cold_cache();
    let h = fx.vol.open_file("/big").unwrap();
    assert_eq!(fx.vol.read(h, 0, 20_000).await.unwrap(), data);
    for (off, len) in [
        (0usize, 1usize),
        (1023, 2),
        (1024, 1024),
        (5000, 3000),
        (9999, 10),
    ] {
        let end = (off + len).min(data.len());
        assert_eq!(
            fx.vol.read(h, off as u64, len).await.unwrap(),
            data[off..end]
        );
    }
    let gets = fx.storage.calls(Op::Get);
    fx.vol.read(h, 0, 10_000).await.unwrap();
    assert_eq!(
        fx.storage.calls(Op::Get),
        gets,
        "second pass is served from the cache"
    );
}

#[tokio::test]
async fn corrupted_remote_data_is_detected_and_never_returned() {
    let mut fx = Fx::new(1024, 1 << 20);
    fx.put_file("/f", &pattern(3000)).await;
    fx.upload_all().await;
    fx.reopen_with_cold_cache();
    let h = fx.vol.open_file("/f").unwrap();
    fx.storage.corrupt_next_gets(1);
    assert_eq!(kind(fx.vol.read(h, 0, 10).await), ErrorKind::Integrity);
    assert_eq!(
        fx.vol.read(h, 0, 10).await.unwrap(),
        pattern(3000)[..10],
        "a clean re-read succeeds"
    );
    fx.reopen_with_cold_cache();
    let h = fx.vol.open_file("/f").unwrap();
    // flip a byte in the stored third part, read only the other parts first
    let refs: Vec<_> = (1..=3)
        .map(|i| telefs_core::storage::RemoteRef(format!("mem-{i}")))
        .collect();
    fx.storage.corrupt(&refs[2]);
    assert!(fx.vol.read(h, 0, 2048).await.is_ok());
    assert_eq!(kind(fx.vol.read(h, 2048, 100).await), ErrorKind::Integrity);
}

#[tokio::test]
async fn ranged_reads_fetch_and_cache_only_the_needed_blocks() {
    let mut fx = Fx::new(1024, 1 << 20); // 256-byte blocks
    let data = pattern(4096);
    fx.put_file("/f", &data).await;
    fx.upload_all().await;
    fx.reopen_with_cold_cache();
    let h = fx.vol.open_file("/f").unwrap();
    assert_eq!(fx.vol.read(h, 300, 10).await.unwrap(), data[300..310]);
    assert_eq!(fx.storage.get_bytes(), 256, "one block, not the whole part");
    assert_eq!(fx.vol.read(h, 300, 10).await.unwrap(), data[300..310]);
    assert_eq!(fx.storage.get_bytes(), 256, "second read is cached");
    assert_eq!(fx.vol.read(h, 250, 20).await.unwrap(), data[250..270]);
    assert_eq!(
        fx.storage.get_bytes(),
        512,
        "only the missing neighbour block is fetched"
    );
    assert_eq!(fx.vol.read(h, 1000, 100).await.unwrap(), data[1000..1100]);
    assert_eq!(
        fx.storage.get_bytes(),
        512 + 512,
        "spans the part boundary: two blocks of two parts"
    );
}

#[tokio::test]
async fn corruption_is_detected_per_block() {
    let mut fx = Fx::new(1024, 1 << 20);
    fx.put_file("/f", &pattern(2048)).await;
    fx.upload_all().await;
    fx.reopen_with_cold_cache();
    fx.storage
        .corrupt_at(&telefs_core::storage::RemoteRef("mem-1".into()), 600); // part 0, block 2
    let h = fx.vol.open_file("/f").unwrap();
    assert_eq!(fx.vol.read(h, 0, 512).await.unwrap(), pattern(2048)[..512]);
    assert_eq!(kind(fx.vol.read(h, 512, 100).await), ErrorKind::Integrity);
    assert_eq!(
        fx.vol.read(h, 768, 256).await.unwrap(),
        pattern(2048)[768..1024]
    );
}

#[tokio::test]
async fn part_size_is_capped_by_the_storage_limit() {
    let fx = Fx::new(4096, 1 << 20);
    fx.storage.set_max_part_size(1000);
    fx.put_file("/f", &pattern(3500)).await;
    fx.upload_all().await;
    assert_eq!(fx.storage.part_count(), 4);
}

/// F09: bytes spilled to remote parts under one part geometry must survive a restart that plans
/// the same range as one base-sized part. The base part has exactly the planned geometry, but
/// it is stale: reusing it would silently drop the spilled edit.
#[tokio::test]
async fn reupload_keeps_bytes_spilled_under_another_part_geometry() {
    let mut fx = Fx::new(2048, 1 << 20);
    fx.put_file("/f", &pattern(2048)).await;
    fx.upload_all().await;

    // Smaller parts with a staging limit: the rewritten bytes leave the disk as remote parts.
    fx.cfg = config(1 << 20, 1 << 20);
    fx.cfg.staging_limit = Some(2048);
    fx.reopen();
    let edited: Vec<u8> = pattern(16 * 1024)
        .iter()
        .map(|b| b.wrapping_add(7))
        .collect();
    let h = fx.vol.open_file("/f").unwrap();
    for (i, c) in edited.chunks(512).enumerate() {
        fx.vol.write(h, (i * 512) as u64, c).await.unwrap();
    }
    fx.vol.flush(h).unwrap();
    fx.vol.close(h).unwrap();

    // The next restart plans the first 2048 bytes as the base part again.
    fx.cfg = config(2048, 1 << 20);
    fx.reopen();
    fx.upload_all().await;
    fx.reopen_with_cold_cache();
    let h = fx.vol.open_file("/f").unwrap();
    assert_eq!(fx.vol.read(h, 0, edited.len()).await.unwrap(), edited);
}

#[tokio::test]
async fn partial_overwrite_of_remote_file_hydrates_then_uploads_a_new_version() {
    let mut fx = Fx::new(1024, 1 << 20);
    let mut data = pattern(3000);
    fx.put_file("/f", &data).await;
    fx.upload_all().await;
    fx.reopen_with_cold_cache();
    let h = fx.vol.open_file("/f").unwrap();
    fx.vol.write(h, 1500, b"PATCH").await.unwrap();
    data[1500..1505].copy_from_slice(b"PATCH");
    assert_eq!(fx.vol.read(h, 0, 3000).await.unwrap(), data);
    fx.vol.flush(h).unwrap();
    fx.upload_all().await;
    assert_eq!(fx.vol.stat("/f").unwrap().version, 2);
    fx.reopen_with_cold_cache();
    let h = fx.vol.open_file("/f").unwrap();
    assert_eq!(fx.vol.read(h, 0, 3000).await.unwrap(), data);
}

#[tokio::test]
async fn old_version_stays_intact_while_the_new_one_fails() {
    let fx = Fx::new(1024, 1 << 20);
    let h = fx.put_file("/f", &pattern(2000)).await; // puts 1-2
    fx.upload_all().await;
    fx.vol.truncate(h, 0).await.unwrap();
    fx.vol.write(h, 0, &[9u8; 2500]).await.unwrap();
    fx.vol.flush(h).unwrap();
    fx.storage.fail_nth(Op::Put, 4, Fault::Permanent);
    let r = fx.vol.process_next().await.unwrap().unwrap();
    assert_eq!(r.outcome, UploadOutcome::Failed);
    assert_eq!(
        fx.vol.process_deletions(10).await.unwrap(),
        0,
        "old parts are not obsolete yet"
    );
    assert_eq!(fx.vol.stat("/f").unwrap().version, 1);
    assert_eq!(
        fx.storage.part_count(),
        3,
        "v1 parts plus the one staged v2 part"
    );
    assert_eq!(fx.vol.retry_failed().unwrap(), 1);
    fx.upload_all().await;
    assert_eq!(fx.vol.process_deletions(10).await.unwrap(), 2);
    assert_eq!(fx.storage.part_count(), 3);
    assert_eq!(fx.vol.stat("/f").unwrap().version, 2);
}

#[tokio::test]
async fn successful_rewrite_queues_old_parts_for_deletion_after_publish() {
    let mut fx = Fx::new(1024, 1 << 20);
    let h = fx.put_file("/f", &pattern(2000)).await;
    fx.upload_all().await;
    assert_eq!(fx.storage.part_count(), 2);
    fx.vol.write(h, 0, b"changed").await.unwrap();
    fx.vol.flush(h).unwrap();
    fx.upload_all().await;
    assert_eq!(
        fx.storage.part_count(),
        3,
        "only the part that changed is uploaded again; the old first part exists until deletion runs"
    );
    assert_eq!(fx.vol.stats().unwrap().queue.obsolete_parts, 2);
    assert_eq!(
        fx.vol.process_deletions(10).await.unwrap(),
        1,
        "the untouched second part is still referenced by the new version"
    );
    assert_eq!(fx.storage.part_count(), 2);
    assert_eq!(fx.vol.stats().unwrap().queue.obsolete_parts, 0);
    fx.reopen_with_cold_cache();
    let h = fx.vol.open_file("/f").unwrap();
    let mut want = pattern(2000);
    want[..7].copy_from_slice(b"changed");
    assert_eq!(fx.vol.read(h, 0, 2000).await.unwrap(), want);
}

#[tokio::test]
async fn failed_deletions_stay_queued_and_are_retried() {
    let fx = Fx::new(1024, 1 << 20);
    let h = fx.put_file("/f", b"one").await;
    fx.upload_all().await;
    fx.vol.write(h, 0, b"two").await.unwrap();
    fx.vol.flush(h).unwrap();
    fx.upload_all().await;
    fx.storage.fail_next(Op::Delete, 1, Fault::Transient);
    assert_eq!(fx.vol.process_deletions(10).await.unwrap(), 0);
    assert_eq!(fx.vol.stats().unwrap().queue.obsolete_parts, 1);
    assert_eq!(fx.vol.process_deletions(10).await.unwrap(), 1);
    assert_eq!(fx.storage.part_count(), 1);
}

#[tokio::test]
async fn empty_and_truncated_files_publish_zero_parts() {
    let mut fx = Fx::new(1024, 1 << 20);
    let h = fx.vol.create("/empty").unwrap();
    fx.vol.close(h).unwrap();
    assert!(
        fx.vol.upload_state("/empty").unwrap().is_none(),
        "untouched files need no upload"
    );
    let h = fx.put_file("/f", b"abc").await;
    fx.upload_all().await;
    fx.vol.truncate(h, 0).await.unwrap();
    fx.vol.flush(h).unwrap();
    fx.upload_all().await;
    fx.reopen_with_cold_cache();
    let st = fx.vol.stat("/f").unwrap();
    assert_eq!((st.size, st.version), (0, 2));
    let h = fx.vol.open_file("/f").unwrap();
    assert_eq!(fx.vol.read(h, 0, 10).await.unwrap(), b"");
}

// ---------- faults, retries, failure ----------

#[tokio::test]
async fn transient_failure_is_retried_without_duplicate_parts() {
    let fx = Fx::new(1000, 1 << 20);
    fx.put_file("/f", &pattern(3500)).await; // 4 parts
    fx.storage.fail_nth(Op::Put, 3, Fault::Transient);
    let r = fx.vol.process_next().await.unwrap().unwrap();
    assert_eq!(r.outcome, UploadOutcome::Retry);
    assert_eq!(fx.storage.part_count(), 2);
    assert_eq!(
        fx.vol.stat("/f").unwrap().version,
        0,
        "partial uploads are never published"
    );
    let r = fx.vol.process_next().await.unwrap().unwrap();
    assert_eq!(r.outcome, UploadOutcome::Confirmed);
    assert_eq!(
        fx.storage.part_count(),
        4,
        "confirmed parts of the first attempt are reused"
    );
    assert_eq!(fx.storage.calls(Op::Put), 5);
    assert_eq!(fx.vol.list("/").unwrap().len(), 1);
    let s = fx.vol.stats().unwrap().queue;
    assert_eq!((s.retries, s.confirmed_bytes), (1, 3500));
}

#[tokio::test]
async fn permanent_failure_marks_job_failed_and_keeps_dirty_data_readable() {
    let fx = Fx::new(1000, 1 << 20);
    let h = fx.put_file("/f", &pattern(2500)).await;
    fx.storage.fail_always(Op::Put, Fault::Permanent);
    let r = fx.vol.process_next().await.unwrap().unwrap();
    assert_eq!(r.outcome, UploadOutcome::Failed);
    let job = fx.vol.upload_state("/f").unwrap().unwrap();
    assert_eq!(job.state, JobState::Failed);
    assert!(job.last_error.unwrap().contains("permanent"));
    assert!(fx.vol.process_next().await.unwrap().is_none());
    let s = fx.vol.stats().unwrap();
    assert_eq!(
        (s.queue.failed, s.queue.failed_bytes, s.cache.dirty_bytes),
        (1, 2500, 2500)
    );
    assert_eq!(fx.vol.read(h, 0, 2500).await.unwrap(), pattern(2500));
    fx.storage.clear_faults();
    assert_eq!(fx.vol.retry_failed().unwrap(), 1);
    fx.upload_all().await;
    assert_eq!(fx.vol.stat("/f").unwrap().version, 1);
}

#[tokio::test]
async fn transient_failures_give_up_after_max_attempts() {
    let fx = Fx::new(1000, 1 << 20);
    fx.put_file("/f", b"x").await;
    fx.storage.fail_always(Op::Put, Fault::Transient);
    let mut outcomes = vec![];
    while let Some(r) = fx.vol.process_next().await.unwrap() {
        outcomes.push(r.outcome);
    }
    use UploadOutcome::*;
    assert_eq!(outcomes, [Retry, Retry, Retry, Failed]);
    assert_eq!(fx.vol.stats().unwrap().queue.retries, 4);
}

#[tokio::test]
async fn storage_failures_while_reading_surface_as_storage_errors() {
    let mut fx = Fx::new(1000, 1 << 20);
    fx.put_file("/f", &pattern(100)).await;
    fx.upload_all().await;
    fx.reopen_with_cold_cache();
    let h = fx.vol.open_file("/f").unwrap();
    fx.storage.fail_next(Op::Get, 1, Fault::Transient);
    assert_eq!(
        kind(fx.vol.read(h, 0, 10).await),
        ErrorKind::StorageTransient
    );
    assert!(fx.vol.read(h, 0, 10).await.is_ok());
}

// ---------- cache limits ----------

#[tokio::test]
async fn unconfirmed_data_is_never_evicted_and_overflow_is_no_space() {
    let fx = Fx::new(1000, 1000);
    let a = fx.put_file("/a", &pattern(600)).await;
    let b = fx.vol.create("/b").unwrap();
    assert_eq!(
        kind(fx.vol.write(b, 0, &pattern(600)).await),
        ErrorKind::NoSpace
    );
    assert_eq!(
        fx.vol.read(a, 0, 600).await.unwrap(),
        pattern(600),
        "dirty data untouched"
    );
    // once /a is confirmed it becomes evictable and /b fits
    fx.upload_all().await;
    fx.vol.write(b, 0, &pattern(600)).await.unwrap();
    assert_eq!(
        fx.vol.read(a, 0, 600).await.unwrap(),
        pattern(600),
        "re-fetched from the remote"
    );
    assert_eq!(fx.vol.stats().unwrap().cache.dirty_bytes, 600);
}

// ---------- crash recovery ----------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn upload_interrupted_mid_flight_completes_after_reopen() {
    let mut fx = Fx::new(1000, 1 << 20);
    let data = pattern(4500); // 5 parts
    fx.put_file("/f", &data).await;
    fx.storage.set_latency(Duration::from_millis(60));
    let vol = fx.vol.clone();
    let task = tokio::spawn(async move { vol.process_next().await });
    wait_until(|| !(fx.storage.part_count() < 2)).await;
    task.abort();
    let _ = task.await;
    assert_eq!(
        fx.vol.upload_state("/f").unwrap().unwrap().state,
        JobState::Uploading
    );
    assert_eq!(fx.vol.stat("/f").unwrap().version, 0);
    fx.storage.set_latency(Duration::ZERO);
    fx.reopen();
    assert_eq!(
        fx.vol.upload_state("/f").unwrap().unwrap().state,
        JobState::Queued
    );
    fx.upload_all().await;
    assert_eq!(fx.storage.part_count(), 5, "no orphan parts left behind");
    assert!(fx.storage.calls(Op::Put) <= 6);
    fx.reopen_with_cold_cache();
    let h = fx.vol.open_file("/f").unwrap();
    assert_eq!(fx.vol.read(h, 0, 5000).await.unwrap(), data);
}

#[tokio::test]
async fn unflushed_writes_are_not_lost_across_a_restart() {
    let mut fx = Fx::new(1000, 1 << 20);
    let h = fx.vol.create("/f").unwrap();
    fx.vol.write(h, 0, b"never flushed").await.unwrap();
    fx.vol.close(h).unwrap(); // a file still open is not complete
    fx.reopen();
    assert_eq!(fx.vol.stat("/f").unwrap().size, 13);
    let h = fx.vol.open_file("/f").unwrap();
    assert_eq!(fx.vol.read(h, 0, 13).await.unwrap(), b"never flushed");
    fx.upload_all().await;
    fx.reopen_with_cold_cache();
    let h = fx.vol.open_file("/f").unwrap();
    assert_eq!(fx.vol.read(h, 0, 13).await.unwrap(), b"never flushed");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn deleting_a_file_during_its_upload_publishes_nothing_and_frees_the_parts() {
    let fx = Fx::new(1000, 1 << 20);
    fx.put_file("/f", &pattern(3000)).await;
    fx.storage.set_latency(Duration::from_millis(40));
    let vol = fx.vol.clone();
    let task = tokio::spawn(async move { vol.process_next().await });
    wait_until(|| !(fx.storage.part_count() < 1)).await;
    fx.vol.delete("/f").unwrap();
    let r = task.await.unwrap().unwrap().unwrap();
    assert_eq!(r.outcome, UploadOutcome::Dropped);
    fx.storage.set_latency(Duration::ZERO);
    fx.vol.process_deletions(100).await.unwrap();
    assert_eq!(fx.storage.part_count(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn writes_during_an_upload_supersede_it_and_the_latest_data_wins() {
    let mut fx = Fx::new(1000, 1 << 20);
    let h = fx.put_file("/f", &vec![1u8; 3000]).await;
    fx.storage.set_latency(Duration::from_millis(40));
    let vol = fx.vol.clone();
    let task = tokio::spawn(async move { vol.process_next().await });
    wait_until(|| !(fx.storage.calls(Op::Put) < 1)).await;
    fx.vol.write(h, 0, &[2u8; 3000]).await.unwrap();
    fx.vol.flush(h).unwrap();
    let r = task.await.unwrap().unwrap().unwrap();
    assert_eq!(r.outcome, UploadOutcome::Superseded);
    fx.storage.set_latency(Duration::ZERO);
    fx.upload_all().await;
    fx.vol.process_deletions(100).await.unwrap();
    assert_eq!(fx.storage.part_count(), 3);
    fx.reopen_with_cold_cache();
    let h = fx.vol.open_file("/f").unwrap();
    assert_eq!(fx.vol.read(h, 0, 3000).await.unwrap(), vec![2u8; 3000]);
}

// ---------- concurrency ----------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn parallel_writers_on_different_and_same_files() {
    let mut fx = Fx::new(1024, 1 << 22);
    let vol = Arc::new(fx.vol.clone());
    let shared = vol.create("/shared").unwrap();
    let mut tasks = vec![];
    for i in 0..8u8 {
        let vol = vol.clone();
        tasks.push(tokio::spawn(async move {
            let h = vol.create(&format!("/f{i}")).unwrap();
            for chunk in 0..10u64 {
                vol.write(h, chunk * 500, &[i; 500]).await.unwrap();
            }
            vol.close(h).unwrap();
            // disjoint 1000-byte regions of one shared file
            vol.write(shared, u64::from(i) * 1000, &[i + 100; 1000])
                .await
                .unwrap();
        }));
    }
    for t in tasks {
        t.await.unwrap();
    }
    vol.flush(shared).unwrap();
    fx.upload_all().await;
    fx.reopen_with_cold_cache();
    for i in 0..8u8 {
        let h = fx.vol.open_file(&format!("/f{i}")).unwrap();
        assert_eq!(fx.vol.read(h, 0, 6000).await.unwrap(), vec![i; 5000]);
    }
    let h = fx.vol.open_file("/shared").unwrap();
    let all = fx.vol.read(h, 0, 9000).await.unwrap();
    assert_eq!(all.len(), 8000);
    for i in 0..8usize {
        assert!(
            all[i * 1000..(i + 1) * 1000]
                .iter()
                .all(|b| *b == i as u8 + 100)
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_readers_never_observe_a_torn_write() {
    let fx = Fx::new(1024, 1 << 22);
    let vol = Arc::new(fx.vol.clone());
    let h = vol.create("/f").unwrap();
    vol.write(h, 0, &[0u8; 4096]).await.unwrap();
    let writer = {
        let vol = vol.clone();
        tokio::spawn(async move {
            for v in 1..=50u8 {
                vol.write(h, 0, &[v; 4096]).await.unwrap();
            }
        })
    };
    let readers: Vec<_> = (0..4)
        .map(|_| {
            let vol = vol.clone();
            tokio::spawn(async move {
                for _ in 0..100 {
                    let d = vol.read(h, 0, 4096).await.unwrap();
                    assert!(d.iter().all(|b| *b == d[0]), "torn read");
                }
            })
        })
        .collect();
    writer.await.unwrap();
    for r in readers {
        r.await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn parallel_uploads_are_bounded_and_complete() {
    let mut fx = Fx::new(500, 1 << 22);
    for i in 0..6 {
        fx.put_file(&format!("/f{i}"), &pattern(1200 + i)).await;
    }
    fx.storage.set_latency(Duration::from_millis(5));
    let reports = fx.vol.run_uploads(3).await.unwrap();
    assert_eq!(reports.len(), 6);
    assert!(
        reports
            .iter()
            .all(|r| r.outcome == UploadOutcome::Confirmed)
    );
    fx.storage.set_latency(Duration::ZERO);
    fx.reopen_with_cold_cache();
    for i in 0..6 {
        let h = fx.vol.open_file(&format!("/f{i}")).unwrap();
        assert_eq!(fx.vol.read(h, 0, 5000).await.unwrap(), pattern(1200 + i));
    }
}

#[tokio::test]
async fn open_creates_the_expected_layout_and_is_reentrant() {
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(MemoryStorage::new());
    let root = dir.path().join("v");
    let v1 = Volume::open(&root, storage.clone(), config(100, 1000)).unwrap();
    v1.mkdir("/x").unwrap();
    drop(v1);
    let v2 = Volume::open(&root, storage, config(100, 1000)).unwrap();
    assert_eq!(v2.list("/").unwrap()[0].name, "x");
}

// ---------- cancellation ----------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancelled_upload_is_requeued_and_resumes_without_duplicates() {
    use tokio_util::sync::CancellationToken;
    let fx = Fx::new(1000, 1 << 20);
    fx.put_file("/f", &pattern(3500)).await; // 4 parts
    fx.storage.set_latency(Duration::from_millis(40));
    let token = CancellationToken::new();
    let (vol, t) = (fx.vol.clone(), token.clone());
    let task = tokio::spawn(async move { vol.process_next_cancellable(&t).await });
    wait_until(|| !(fx.storage.part_count() < 1)).await;
    token.cancel();
    let r = task.await.unwrap().unwrap().unwrap();
    assert_eq!(r.outcome, UploadOutcome::Cancelled);
    let job = fx.vol.upload_state("/f").unwrap().unwrap();
    assert_eq!(
        (job.state, job.attempts),
        (JobState::Queued, 0),
        "cancelling is not a failure"
    );
    assert_eq!(fx.vol.stat("/f").unwrap().version, 0);
    fx.storage.set_latency(Duration::ZERO);
    fx.upload_all().await;
    assert_eq!(
        fx.storage.part_count(),
        4,
        "uploaded parts are reused, nothing is duplicated"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pausing_an_in_flight_upload_keeps_local_bytes_and_resumes_after_reopen() {
    let mut fx = Fx::new(1000, 1 << 20);
    let data = pattern(6000);
    let handle = fx.put_file("/paused.bin", &data).await;
    let file = fx
        .vol
        .upload_progress(0)
        .unwrap()
        .0
        .into_iter()
        .find(|file| file.path == "/paused.bin")
        .unwrap();
    fx.storage.set_latency(Duration::from_millis(100));
    let volume = fx.vol.clone();
    let upload = tokio::spawn(async move { volume.process_next().await });

    wait_until(|| fx.storage.max_in_flight(Op::Put) > 0).await;
    assert!(
        fx.vol
            .set_upload_paused("/paused.bin", file.node, file.publication_id, true)
            .unwrap()
    );
    let report = upload.await.unwrap().unwrap().unwrap();
    assert_eq!(report.outcome, UploadOutcome::Superseded);
    assert_eq!(fx.vol.active_upload_parts(), 0);
    assert_eq!(fx.vol.read(handle, 0, data.len()).await.unwrap(), data);

    fx.reopen();
    let resumed_file = fx
        .vol
        .upload_progress(0)
        .unwrap()
        .0
        .into_iter()
        .find(|file| file.path == "/paused.bin")
        .unwrap();
    assert_eq!(
        resumed_file.state,
        telefs_core::volume::UploadFileState::Paused
    );
    let reopened = fx.vol.open_file("/paused.bin").unwrap();
    assert_eq!(fx.vol.read(reopened, 0, data.len()).await.unwrap(), data);
    let puts_while_paused = fx.storage.calls(Op::Put);
    assert!(fx.vol.run_uploads(2).await.unwrap().is_empty());
    assert_eq!(fx.storage.calls(Op::Put), puts_while_paused);

    assert!(
        fx.vol
            .set_upload_paused("/paused.bin", file.node, file.publication_id, false)
            .unwrap()
    );
    fx.upload_all().await;
}

#[tokio::test]
async fn pausing_a_ram_staged_upload_survives_a_graceful_restart() {
    let mut cfg = config(1000, 1 << 20);
    cfg.memory_staging = true;
    let mut fx = Fx::with_config(cfg);
    let data = pattern(6000);
    let handle = fx.put_file("/paused-ram.bin", &data).await;
    let file = fx
        .vol
        .upload_progress(0)
        .unwrap()
        .0
        .into_iter()
        .find(|file| file.path == "/paused-ram.bin")
        .unwrap();

    assert!(fx.vol.memory_staging_stats().0 > 0);
    assert!(
        fx.vol
            .set_upload_paused("/paused-ram.bin", file.node, file.publication_id, true)
            .unwrap()
    );
    assert_eq!(fx.vol.read(handle, 0, data.len()).await.unwrap(), data);
    fx.vol.close(handle).unwrap(); // a graceful restart of a file still open would hold it

    fx.vol.persist_pending_writes_to_disk().unwrap();
    fx.reopen();
    let resumed_file = fx
        .vol
        .upload_progress(0)
        .unwrap()
        .0
        .into_iter()
        .find(|file| file.path == "/paused-ram.bin")
        .unwrap();
    assert_eq!(
        resumed_file.state,
        telefs_core::volume::UploadFileState::Paused
    );
    let reopened = fx.vol.open_file("/paused-ram.bin").unwrap();
    assert_eq!(fx.vol.read(reopened, 0, data.len()).await.unwrap(), data);
    assert!(fx.vol.run_uploads(2).await.unwrap().is_empty());

    assert!(
        fx.vol
            .set_upload_paused("/paused-ram.bin", file.node, file.publication_id, false)
            .unwrap()
    );
    fx.upload_all().await;
}

#[tokio::test]
async fn pause_all_keeps_each_upload_out_of_the_claim_queue() {
    let fx = Fx::new(1000, 1 << 20);
    fx.put_file("/one.bin", &pattern(2000)).await;
    fx.put_file("/two.bin", &pattern(3000)).await;

    assert_eq!(fx.vol.pause_all_uploads().unwrap(), 2);
    assert!(fx.vol.run_uploads(2).await.unwrap().is_empty());
    assert!(
        fx.vol
            .upload_progress(0)
            .unwrap()
            .0
            .iter()
            .all(|file| file.state == telefs_core::volume::UploadFileState::Paused)
    );

    assert_eq!(fx.vol.resume_all_uploads().unwrap(), 2);
    assert_eq!(fx.vol.run_uploads(2).await.unwrap().len(), 2);
}

/// Regression (review 4901340564): cancellation while waiting for the upload slot must requeue
/// the claimed job without waiting for the upload currently using that slot. (Uploads have
/// their own slots, apart from reads: the holder is another file's upload.)
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancelled_upload_waiting_for_remote_slot_is_requeued_promptly() {
    use tokio_util::sync::CancellationToken;

    let mut cfg = config(1000, 1 << 20);
    cfg.max_remote_concurrency = 1;
    let fx = Fx::with_config(cfg);
    // The first upload holds the only upload slot until the gate opens: no timer to race.
    fx.put_file("/busy", &pattern(500)).await;
    fx.storage.close_gate(Op::Put);
    let busy_vol = fx.vol.clone();
    let busy_task = tokio::spawn(async move {
        busy_vol
            .process_next_cancellable(&CancellationToken::new())
            .await
    });
    wait_until(|| fx.storage.max_in_flight(Op::Put) > 0).await;

    fx.put_file("/pending", &pattern(500)).await;
    let puts_before = fx.storage.calls(Op::Put);
    let token = CancellationToken::new();
    let (vol, worker_token) = (fx.vol.clone(), token.clone());
    let worker = tokio::spawn(async move { vol.process_next_cancellable(&worker_token).await });
    wait_until(|| {
        fx.vol
            .upload_state("/pending")
            .unwrap()
            .is_some_and(|job| job.state == JobState::Uploading)
    })
    .await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        fx.storage.max_in_flight(Op::Put),
        1,
        "the byte budget must not admit another part past the count limit"
    );

    token.cancel();
    // The worker must return while the other upload still holds the slot; the bound is only a
    // hang guard.
    let report = tokio::time::timeout(Duration::from_secs(60), worker)
        .await
        .expect("cancellation must interrupt waiting for the upload slot")
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(
        !busy_task.is_finished(),
        "the cancelled upload returned without waiting for the slot holder"
    );
    assert_eq!(report.outcome, UploadOutcome::Cancelled);
    let job = fx.vol.upload_state("/pending").unwrap().unwrap();
    assert_eq!((job.state, job.attempts), (JobState::Queued, 0));
    assert_eq!(
        fx.storage.calls(Op::Put),
        puts_before,
        "no remote upload starts before the semaphore is acquired"
    );

    fx.storage.open_gate(Op::Put);
    busy_task.await.unwrap().unwrap();
    fx.upload_all().await;
    assert_eq!(fx.vol.stat("/pending").unwrap().version, 1);
    assert_eq!(fx.vol.stat("/busy").unwrap().version, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancelled_read_returns_cancelled_and_the_next_read_works() {
    use tokio_util::sync::CancellationToken;
    let mut fx = Fx::new(1000, 1 << 20);
    fx.put_file("/f", &pattern(2000)).await;
    fx.upload_all().await;
    fx.reopen_with_cold_cache();
    let h = fx.vol.open_file("/f").unwrap();
    fx.storage.set_latency(Duration::from_millis(500));
    let token = CancellationToken::new();
    let t = token.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(30)).await;
        t.cancel();
    });
    assert_eq!(
        kind(fx.vol.read_cancellable(h, 0, 100, &token).await),
        ErrorKind::Cancelled
    );
    fx.storage.set_latency(Duration::ZERO);
    assert_eq!(fx.vol.read(h, 0, 100).await.unwrap(), pattern(2000)[..100]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancelled_run_uploads_stops_taking_new_jobs() {
    use tokio_util::sync::CancellationToken;
    let fx = Fx::new(1000, 1 << 20);
    for i in 0..4 {
        fx.put_file(&format!("/f{i}"), &pattern(500)).await;
    }
    let token = CancellationToken::new();
    token.cancel();
    let reports = fx.vol.run_uploads_cancellable(2, &token).await.unwrap();
    assert!(reports.is_empty());
    assert_eq!(
        fx.vol.stats().unwrap().queue.queued,
        4,
        "nothing was claimed or lost"
    );
}

// ---------- purge policy ----------

#[tokio::test]
async fn deleted_and_replaced_files_are_purged_remotely_only_after_the_grace_period() {
    let mut fx = Fx::new(1024, 1 << 20);
    fx.cfg.purge_grace = Duration::from_secs(3600);
    fx.reopen();
    fx.put_file("/gone", &pattern(2000)).await; // 2 parts
    fx.put_file("/old", &pattern(1000)).await;
    let new = fx.put_file("/new", &pattern(500)).await;
    fx.upload_all().await;
    fx.vol.close(new).unwrap();
    fx.vol.delete("/gone").unwrap();
    fx.vol.rename("/new", "/old", true).unwrap();
    assert_eq!(
        fx.vol.purge_tombstones().unwrap(),
        0,
        "inside the grace period"
    );
    assert_eq!(fx.vol.process_deletions(100).await.unwrap(), 0);
    assert_eq!(fx.storage.part_count(), 4, "nothing was removed remotely");

    fx.cfg.purge_grace = Duration::ZERO;
    fx.reopen();
    assert_eq!(
        fx.vol.purge_tombstones().unwrap(),
        3,
        "deleted /gone (2 parts) and replaced /old (1)"
    );
    assert_eq!(fx.vol.process_deletions(100).await.unwrap(), 3);
    assert_eq!(fx.storage.part_count(), 1);
    assert_eq!(fx.vol.purge_tombstones().unwrap(), 0, "idempotent");
}

#[tokio::test]
async fn live_files_are_never_purged() {
    let fx = Fx::new(1024, 1 << 20);
    fx.put_file("/keep", &pattern(2000)).await;
    fx.upload_all().await;
    assert_eq!(fx.vol.purge_tombstones().unwrap(), 0);
    assert_eq!(fx.storage.part_count(), 2);
}

#[tokio::test]
async fn parts_shared_with_a_live_file_are_not_deleted_remotely() {
    let fx = Fx::new(1024, 1 << 20);
    fx.put_file("/a", &pattern(100)).await;
    // different bytes, so that /b first has a part of its own
    fx.put_file("/b", &[7; 100]).await;
    fx.upload_all().await;
    let (a, b) = (fx.vol.stat("/a").unwrap().id, fx.vol.stat("/b").unwrap().id);
    // make b reference a's remote part, as a future copy-on-write copy would
    let conn = rusqlite::Connection::open(fx.root().join("catalog.db")).unwrap();
    conn.execute(
        "UPDATE parts SET remote_ref = (SELECT remote_ref FROM parts WHERE node = ?1) WHERE node = ?2",
        (a as i64, b as i64),
    )
    .unwrap();
    fx.vol.delete("/a").unwrap();
    assert_eq!(
        fx.vol.purge_tombstones().unwrap(),
        0,
        "still referenced by /b"
    );
    fx.vol.delete("/b").unwrap();
    assert_eq!(fx.vol.purge_tombstones().unwrap(), 2);
    fx.vol.process_deletions(10).await.unwrap();
    assert_eq!(
        fx.storage.part_count(),
        1,
        "only b's orphaned original remains"
    );
}

// ---------- direct mode ----------

fn direct() -> Fx {
    let mut cfg = config(1024, 1 << 20);
    cfg.direct_mode = true;
    Fx::with_config(cfg)
}

#[tokio::test]
async fn direct_mode_takes_sequential_writes_and_keeps_no_clean_cache() {
    let fx = direct();
    let data = pattern(3000);
    let h = fx.vol.create("/f").unwrap();
    for chunk in data.chunks(700) {
        let at = fx.vol.fstat(h).unwrap().size;
        fx.vol.write(h, at, chunk).await.unwrap();
    }
    assert_eq!(
        fx.vol.read(h, 0, 3000).await.unwrap(),
        data,
        "pending data is readable"
    );
    fx.vol.flush(h).unwrap();
    fx.upload_all().await;
    assert_eq!(
        fx.vol.stats().unwrap().cache.used,
        0,
        "nothing stays cached after the upload"
    );
    let gets = fx.storage.calls(Op::Get);
    assert_eq!(fx.vol.read(h, 0, 3000).await.unwrap(), data);
    assert_eq!(fx.vol.read(h, 0, 3000).await.unwrap(), data);
    assert!(
        fx.storage.calls(Op::Get) >= gets + 2,
        "every read goes to the remote"
    );
    assert_eq!(fx.vol.stats().unwrap().cache.used, 0);
}

#[tokio::test]
async fn direct_mode_edits_in_place_by_part_and_keeps_no_clean_cache() {
    let fx = direct();
    let h = fx.vol.create("/f").unwrap();
    fx.vol.write(h, 0, &[1u8; 100]).await.unwrap();
    // random writes are fine now: they only touch the blocks they need
    fx.vol.write(h, 50, &[2u8; 10]).await.unwrap();
    fx.vol.write(h, 200, &[3u8; 10]).await.unwrap();
    fx.vol.truncate(h, 500).await.unwrap();
    let mut want = vec![0u8; 500];
    want[..100].fill(1);
    want[50..60].fill(2);
    want[200..210].fill(3);
    assert_eq!(fx.vol.read(h, 0, 600).await.unwrap(), want);
    fx.vol.flush(h).unwrap();
    fx.upload_all().await;
    assert_eq!(fx.vol.stats().unwrap().cache.used, 0);
    // a published file can be patched and appended to
    fx.vol.write(h, 100, b"more").await.unwrap();
    fx.vol.write(h, 0, b"patch").await.unwrap();
    want[100..104].copy_from_slice(b"more");
    want[..5].copy_from_slice(b"patch");
    assert_eq!(fx.vol.read(h, 0, 600).await.unwrap(), want);
    fx.vol.flush(h).unwrap();
    fx.upload_all().await;
    assert_eq!(fx.vol.stats().unwrap().cache.used, 0);
    assert_eq!(fx.vol.read(h, 0, 600).await.unwrap(), want);
    fx.vol.truncate(h, 0).await.unwrap();
    fx.vol.write(h, 0, b"rewritten").await.unwrap();
    fx.vol.flush(h).unwrap();
    fx.upload_all().await;
    assert_eq!(fx.vol.read(h, 0, 100).await.unwrap(), b"rewritten");
}

// ---------- review findings ----------

#[tokio::test]
async fn new_writes_after_a_failed_job_are_staged_again() {
    let mut fx = Fx::new(1000, 1 << 20);
    let h = fx.put_file("/f", &pattern(500)).await;
    fx.storage.fail_always(Op::Put, Fault::Permanent);
    assert_eq!(
        fx.vol.process_next().await.unwrap().unwrap().outcome,
        UploadOutcome::Failed
    );
    fx.storage.clear_faults();
    fx.vol.write(h, 0, b"newer").await.unwrap();
    assert_eq!(
        fx.vol.upload_state("/f").unwrap().unwrap().state,
        JobState::Staged
    );
    fx.vol.flush(h).unwrap();
    fx.upload_all().await;
    fx.reopen_with_cold_cache();
    let h = fx.vol.open_file("/f").unwrap();
    assert_eq!(fx.vol.read(h, 0, 5).await.unwrap(), b"newer");
}

#[tokio::test]
async fn rename_replace_discards_only_the_replaced_nodes_unconfirmed_data() {
    let fx = Fx::new(1000, 1 << 20);
    let moved = fx.vol.create("/moved").unwrap();
    fx.vol.write(moved, 0, b"mine").await.unwrap();
    let old = fx.vol.create("/old").unwrap();
    fx.vol.write(old, 0, b"stale").await.unwrap();
    fx.vol.rename("/moved", "/old", true).unwrap();
    assert_eq!(fx.vol.read(moved, 0, 4).await.unwrap(), b"mine");
    assert_eq!(kind(fx.vol.read(old, 0, 5).await), ErrorKind::NotFound);
    assert_eq!(fx.vol.stats().unwrap().cache.dirty_bytes, 4);
}

// ---------- encryption ----------

use telefs_core::crypto::{KdfParams, MemoryKeyStore, change_password, create_key, unlock_key};

fn cheap_kdf() -> KdfParams {
    KdfParams {
        memory_kib: 8,
        iterations: 1,
        parallelism: 1,
    }
}

fn new_key(password: &str) -> (MemoryKeyStore, telefs_core::crypto::MasterKey) {
    let store = MemoryKeyStore::new();
    let key = create_key(&store, password, cheap_kdf()).unwrap();
    (store, key)
}

const SECRET: &[u8] = b"TOP-SECRET-PAYLOAD-";

fn secret(len: usize) -> Vec<u8> {
    SECRET.iter().copied().cycle().take(len).collect()
}

#[tokio::test]
async fn encrypted_blocks_hide_plaintext_and_roundtrip() {
    let (_s, key) = new_key("password");
    let mut fx = Fx::encrypted(1024, 1 << 20, key); // stored blocks of 256 = 216 plain + 40
    fx.put_file("/f", &secret(3000)).await;
    fx.upload_all().await;
    for part in fx.storage.all_parts() {
        assert!(
            !part.windows(10).any(|w| w == &SECRET[..10]),
            "plaintext leaked to the remote"
        );
    }
    // 1024+1024+952 plaintext bytes in 5+5+5 blocks of 216, 40 bytes added per block
    assert_eq!(fx.storage.stored_bytes(), 3000 + 15 * 40);
    fx.reopen_with_cold_cache();
    let h = fx.vol.open_file("/f").unwrap();
    assert_eq!(fx.vol.read(h, 0, 4000).await.unwrap(), secret(3000));
    assert_eq!(
        fx.vol.read(h, 1500, 40).await.unwrap(),
        secret(3000)[1500..1540]
    );
}

#[tokio::test]
async fn encrypted_ranged_reads_fetch_one_stored_block() {
    let (_s, key) = new_key("password");
    let mut fx = Fx::encrypted(1024, 1 << 20, key);
    fx.put_file("/f", &secret(3000)).await;
    fx.upload_all().await;
    fx.reopen_with_cold_cache();
    let h = fx.vol.open_file("/f").unwrap();
    assert_eq!(
        fx.vol.read(h, 300, 10).await.unwrap(),
        secret(3000)[300..310]
    );
    assert_eq!(
        fx.storage.get_bytes(),
        256,
        "exactly one stored (aligned) block"
    );
}

#[tokio::test]
async fn tampered_encrypted_data_is_rejected() {
    let (_s, key) = new_key("password");
    let mut fx = Fx::encrypted(1024, 1 << 20, key);
    fx.put_file("/f", &secret(2000)).await;
    fx.upload_all().await;
    fx.reopen_with_cold_cache();
    fx.storage
        .corrupt_at(&telefs_core::storage::RemoteRef("mem-1".into()), 300);
    let h = fx.vol.open_file("/f").unwrap();
    assert!(fx.vol.read(h, 0, 10).await.is_ok(), "block 0 is intact");
    assert_eq!(
        kind(fx.vol.read(h, 216, 10).await),
        ErrorKind::Integrity,
        "block 1 is not"
    );
}

#[tokio::test]
async fn wrong_or_missing_key_cannot_read_encrypted_parts() {
    let (_s, key) = new_key("password");
    let mut fx = Fx::encrypted(1024, 1 << 20, key);
    fx.put_file("/f", &secret(500)).await;
    fx.upload_all().await;
    let (_s2, other) = new_key("password");
    fx.key = Some(other);
    fx.reopen_with_cold_cache();
    let h = fx.vol.open_file("/f").unwrap();
    assert_eq!(
        kind(fx.vol.read(h, 0, 10).await),
        ErrorKind::Integrity,
        "authentication fails"
    );
    fx.key = None;
    fx.reopen_with_cold_cache();
    let h = fx.vol.open_file("/f").unwrap();
    assert_eq!(kind(fx.vol.read(h, 0, 10).await), ErrorKind::KeyUnavailable);
}

#[tokio::test]
async fn changing_the_password_rewraps_the_key_without_touching_data() {
    let (store, key) = new_key("old password");
    let mut fx = Fx::encrypted(1024, 1 << 20, key);
    fx.put_file("/f", &secret(2500)).await;
    fx.upload_all().await;
    let (puts, parts) = (fx.storage.calls(Op::Put), fx.storage.part_count());
    change_password(&store, "old password", "new password", cheap_kdf()).unwrap();
    assert_eq!(
        unlock_key(&store, "old password").unwrap_err().kind(),
        ErrorKind::BadPassword
    );
    fx.key = Some(unlock_key(&store, "new password").unwrap());
    fx.reopen_with_cold_cache();
    let h = fx.vol.open_file("/f").unwrap();
    assert_eq!(fx.vol.read(h, 0, 3000).await.unwrap(), secret(2500));
    assert_eq!(
        (fx.storage.calls(Op::Put), fx.storage.part_count()),
        (puts, parts),
        "no re-encryption"
    );
}

#[tokio::test]
async fn encrypted_upload_retries_leave_no_orphan_parts() {
    let (_s, key) = new_key("password");
    let fx = Fx::encrypted(1000, 1 << 20, key);
    fx.put_file("/f", &secret(3500)).await;
    fx.storage.fail_nth(Op::Put, 3, Fault::Transient);
    assert_eq!(
        fx.vol.process_next().await.unwrap().unwrap().outcome,
        UploadOutcome::Retry
    );
    assert_eq!(
        fx.vol.process_next().await.unwrap().unwrap().outcome,
        UploadOutcome::Confirmed
    );
    fx.vol.process_deletions(100).await.unwrap();
    assert_eq!(fx.storage.part_count(), 4);
}

#[derive(Default)]
struct CapturedUploadAttempts {
    attempts: std::sync::Mutex<Vec<(UploadId, Vec<u8>)>>,
}

impl RemoteStorage for CapturedUploadAttempts {
    async fn put_part<R: AsyncRead + Send + Unpin>(
        &self,
        len: u64,
        data: R,
    ) -> Result<RemoteRef, StorageError> {
        let id = UploadId::new_random().map_err(|e| StorageError::permanent(e.to_string()))?;
        self.put_part_with_id(id, len, data).await
    }

    async fn put_part_with_id<R: AsyncRead + Send + Unpin>(
        &self,
        id: UploadId,
        len: u64,
        data: R,
    ) -> Result<RemoteRef, StorageError> {
        let mut bytes = Vec::new();
        data.take(len)
            .read_to_end(&mut bytes)
            .await
            .map_err(|e| StorageError::transient(e.to_string()))?;
        assert_eq!(bytes.len() as u64, len);
        let mut attempts = self.attempts.lock().unwrap();
        attempts.push((id, bytes));
        if attempts.len() == 1 {
            Err(StorageError::transient("response lost after remote accept"))
        } else {
            Ok(RemoteRef(format!("capture-{}", attempts.len())))
        }
    }

    async fn get_range(
        &self,
        _r: &RemoteRef,
        _offset: u64,
        _len: u64,
    ) -> Result<Vec<u8>, StorageError> {
        Err(StorageError::permanent("unused in upload retry test"))
    }

    async fn delete(&self, _r: &RemoteRef) -> Result<(), StorageError> {
        Ok(())
    }
}

#[derive(Default)]
struct GeometryUploadAttempts {
    attempts: std::sync::Mutex<Vec<(UploadId, u64, Vec<u8>)>>,
}

impl RemoteStorage for GeometryUploadAttempts {
    async fn put_part<R: AsyncRead + Send + Unpin>(
        &self,
        len: u64,
        data: R,
    ) -> Result<RemoteRef, StorageError> {
        let id = UploadId::new_random().map_err(|e| StorageError::permanent(e.to_string()))?;
        self.put_part_with_id(id, len, data).await
    }

    async fn put_part_with_id<R: AsyncRead + Send + Unpin>(
        &self,
        id: UploadId,
        len: u64,
        data: R,
    ) -> Result<RemoteRef, StorageError> {
        let mut bytes = Vec::new();
        data.take(len)
            .read_to_end(&mut bytes)
            .await
            .map_err(|e| StorageError::transient(e.to_string()))?;
        assert_eq!(bytes.len() as u64, len);
        let mut attempts = self.attempts.lock().unwrap();
        attempts.push((id, len, bytes));
        if attempts.len() == 3 {
            Err(StorageError::transient("response lost after remote accept"))
        } else {
            Ok(RemoteRef(format!("geometry-{}", attempts.len())))
        }
    }

    async fn get_range(
        &self,
        _r: &RemoteRef,
        _offset: u64,
        _len: u64,
    ) -> Result<Vec<u8>, StorageError> {
        Err(StorageError::permanent("unused in geometry retry test"))
    }

    async fn delete(&self, _r: &RemoteRef) -> Result<(), StorageError> {
        Ok(())
    }
}

#[derive(Default)]
struct AcceptedGeometryPublish {
    attempts: std::sync::Mutex<Vec<(UploadId, u64, Vec<u8>)>>,
    accepted: std::sync::Mutex<HashMap<UploadId, RemoteRef>>,
    lost: std::sync::Mutex<Option<(UploadId, RemoteRef)>>,
    deleted: std::sync::Mutex<Vec<RemoteRef>>,
    /// Each lookup of an identity, with the number of puts made before it.
    lookups: std::sync::Mutex<Vec<(UploadId, usize)>>,
}

impl RemoteStorage for AcceptedGeometryPublish {
    async fn put_part<R: AsyncRead + Send + Unpin>(
        &self,
        len: u64,
        data: R,
    ) -> Result<RemoteRef, StorageError> {
        let id = UploadId::new_random().map_err(|e| StorageError::permanent(e.to_string()))?;
        self.put_part_with_id(id, len, data).await
    }

    async fn put_part_with_id<R: AsyncRead + Send + Unpin>(
        &self,
        id: UploadId,
        len: u64,
        data: R,
    ) -> Result<RemoteRef, StorageError> {
        let mut bytes = Vec::new();
        data.take(len)
            .read_to_end(&mut bytes)
            .await
            .map_err(|e| StorageError::transient(e.to_string()))?;
        assert_eq!(bytes.len() as u64, len);

        let call_count = {
            let mut attempts = self.attempts.lock().unwrap();
            attempts.push((id, len, bytes));
            attempts.len()
        };
        let remote = {
            let mut accepted = self.accepted.lock().unwrap();
            if let Some((_, remote)) = accepted.iter().find(|(accepted_id, _)| **accepted_id == id)
            {
                remote.clone()
            } else {
                let remote = RemoteRef(format!("accepted-{}", accepted.len() + 1));
                accepted.insert(id, remote.clone());
                remote
            }
        };
        if call_count == 3 {
            *self.lost.lock().unwrap() = Some((id, remote));
            Err(StorageError::transient("response lost after remote accept"))
        } else {
            Ok(remote)
        }
    }

    async fn get_range(
        &self,
        _r: &RemoteRef,
        _offset: u64,
        _len: u64,
    ) -> Result<Vec<u8>, StorageError> {
        Err(StorageError::permanent("unused in uncertain geometry test"))
    }

    async fn delete(&self, remote: &RemoteRef) -> Result<(), StorageError> {
        self.deleted.lock().unwrap().push(remote.clone());
        self.accepted
            .lock()
            .unwrap()
            .retain(|_, accepted| accepted != remote);
        Ok(())
    }

    async fn resolve_part_upload(&self, id: UploadId) -> Result<Option<RemoteRef>, StorageError> {
        let puts = self.attempts.lock().unwrap().len();
        self.lookups.lock().unwrap().push((id, puts));
        match self.accepted.lock().unwrap().get(&id).cloned() {
            Some(remote) => Ok(Some(remote)),
            None => Err(StorageError::transient(
                "upload identity is not searchable yet",
            )),
        }
    }
}

#[tokio::test]
async fn a_never_dispatched_attempt_does_not_block_a_later_edit() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("vol");
    let storage = Arc::new(AcceptedGeometryPublish::default());
    let vol = Volume::open(&root, storage.clone(), config(1000, 1 << 20)).unwrap();
    let handle = vol.create("/f").unwrap();
    vol.write(handle, 0, b"old").await.unwrap();
    vol.flush(handle).unwrap();
    let node = vol.stat("/f").unwrap();

    // Simulate a durable journal row left by a crash before the storage call began.
    let upload_id = UploadId::new_random().unwrap();
    let publication_id = UploadId::new_random().unwrap();
    let db = rusqlite::Connection::open(root.join("catalog.db")).unwrap();
    let has_dispatched: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('upload_attempts') WHERE name = 'dispatched')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    if has_dispatched {
        db.execute(
            "INSERT INTO upload_attempts(upload_id, publication_id, node, version, idx, offset, len,
                                         block_size, overhead, dispatched)
             VALUES (?1, ?2, ?3, ?4, 0, 0, 3, 1048576, 0, 0)",
            (
                upload_id.as_bytes().as_slice(),
                publication_id.as_bytes().as_slice(),
                node.id as i64,
                (node.version + 1) as i64,
            ),
        )
        .unwrap();
    } else {
        db.execute(
            "INSERT INTO upload_attempts(upload_id, publication_id, node, version, idx, offset, len,
                                         block_size, overhead)
             VALUES (?1, ?2, ?3, ?4, 0, 0, 3, 1048576, 0)",
            (
                upload_id.as_bytes().as_slice(),
                publication_id.as_bytes().as_slice(),
                node.id as i64,
                (node.version + 1) as i64,
            ),
        )
        .unwrap();
    }
    drop(db);

    vol.write(handle, 0, b"new").await.unwrap();
    vol.flush(handle).unwrap();
    let result = vol.process_next().await;

    assert!(
        matches!(result, Ok(Some(report)) if report.outcome == UploadOutcome::Confirmed),
        "the new generation must upload after discarding the never-dispatched attempt: {result:?}"
    );
    assert_eq!(storage.attempts.lock().unwrap().len(), 1);
    assert_eq!(storage.attempts.lock().unwrap()[0].2, b"new");
}

#[tokio::test]
async fn a_dispatched_attempt_that_cannot_be_resolved_does_not_block_a_later_edit() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("vol");
    let storage = Arc::new(AcceptedGeometryPublish::default());
    let vol = Volume::open(&root, storage.clone(), config(1000, 1 << 20)).unwrap();
    let handle = vol.create("/f").unwrap();
    vol.write(handle, 0, b"old").await.unwrap();
    vol.flush(handle).unwrap();
    let node = vol.stat("/f").unwrap();

    // A previous publication was dispatched, but its identity never becomes searchable.
    let upload_id = UploadId::new_random().unwrap();
    let publication_id = UploadId::new_random().unwrap();
    let db = rusqlite::Connection::open(root.join("catalog.db")).unwrap();
    db.execute(
        "INSERT INTO upload_attempts(upload_id, publication_id, node, version, idx, offset, len,
                                     block_size, overhead, dispatched)
         VALUES (?1, ?2, ?3, ?4, 0, 0, 3, 1048576, 0, 1)",
        (
            upload_id.as_bytes().as_slice(),
            publication_id.as_bytes().as_slice(),
            node.id as i64,
            (node.version + 1) as i64,
        ),
    )
    .unwrap();

    vol.write(handle, 0, b"new").await.unwrap();
    vol.flush(handle).unwrap();
    let result = vol.process_next().await;

    assert!(
        matches!(result, Ok(Some(report)) if report.outcome == UploadOutcome::Confirmed),
        "the current edit must publish while the old reconciliation stays pending: {result:?}"
    );
    assert_eq!(storage.attempts.lock().unwrap().len(), 1);
    assert_eq!(storage.attempts.lock().unwrap()[0].2, b"new");
    let pending: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM upload_attempts WHERE upload_id = ?1",
            [upload_id.as_bytes().as_slice()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(pending, 1, "the unresolved attempt must stay pending");
}

#[tokio::test]
async fn a_pending_dispatched_attempt_is_reconciled_without_another_upload() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("vol");
    let storage = Arc::new(AcceptedGeometryPublish::default());
    let vol = Volume::open(&root, storage.clone(), config(1000, 1 << 20)).unwrap();
    let handle = vol.create("/f").unwrap();
    vol.write(handle, 0, b"old").await.unwrap();
    vol.flush(handle).unwrap();
    assert_eq!(
        vol.process_next().await.unwrap().unwrap().outcome,
        UploadOutcome::Confirmed
    );
    let node = vol.stat("/f").unwrap();

    // A dispatched attempt of an older publication whose part the remote accepted.
    let upload_id = UploadId::new_random().unwrap();
    let publication_id = UploadId::new_random().unwrap();
    let remote = RemoteRef("accepted-late".into());
    storage
        .accepted
        .lock()
        .unwrap()
        .insert(upload_id, remote.clone());
    let db = rusqlite::Connection::open(root.join("catalog.db")).unwrap();
    db.execute(
        "INSERT INTO upload_attempts(upload_id, publication_id, node, version, idx, offset, len,
                                     block_size, overhead, dispatched)
         VALUES (?1, ?2, ?3, ?4, 0, 0, 3, 1048576, 0, 1)",
        (
            upload_id.as_bytes().as_slice(),
            publication_id.as_bytes().as_slice(),
            node.id as i64,
            (node.version + 1) as i64,
        ),
    )
    .unwrap();

    // No further upload of this file: maintenance alone must collect the attempt.
    vol.process_deletions(100).await.unwrap();
    let pending: i64 = db
        .query_row("SELECT COUNT(*) FROM upload_attempts", [], |row| row.get(0))
        .unwrap();
    assert_eq!(pending, 0, "the attempt must be reconciled");
    assert!(
        storage.deleted.lock().unwrap().contains(&remote),
        "the accepted part must reach remote cleanup"
    );
}

#[tokio::test]
async fn unresolvable_attempts_do_not_starve_a_resolvable_one_behind_them() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("vol");
    let storage = Arc::new(AcceptedGeometryPublish::default());
    let vol = Volume::open(&root, storage.clone(), config(1000, 1 << 20)).unwrap();
    let handle = vol.create("/f").unwrap();
    vol.write(handle, 0, b"old").await.unwrap();
    vol.flush(handle).unwrap();
    assert_eq!(
        vol.process_next().await.unwrap().unwrap().outcome,
        UploadOutcome::Confirmed
    );
    let node = vol.stat("/f").unwrap();

    // `limit` attempts whose lookup always fails, then one the remote did accept.
    let limit = 2usize;
    let remote = RemoteRef("accepted-behind".into());
    let db = rusqlite::Connection::open(root.join("catalog.db")).unwrap();
    for i in 0..=limit {
        let upload_id = UploadId::new_random().unwrap();
        let publication_id = UploadId::new_random().unwrap();
        if i == limit {
            storage
                .accepted
                .lock()
                .unwrap()
                .insert(upload_id, remote.clone());
        }
        db.execute(
            "INSERT INTO upload_attempts(upload_id, publication_id, node, version, idx, offset, len,
                                         block_size, overhead, dispatched)
             VALUES (?1, ?2, ?3, ?4, ?5, 0, 3, 1048576, 0, 1)",
            (
                upload_id.as_bytes().as_slice(),
                publication_id.as_bytes().as_slice(),
                node.id as i64,
                (node.version + 1) as i64,
                i as i64,
            ),
        )
        .unwrap();
    }

    for _ in 0..4 {
        vol.process_deletions(limit).await.unwrap();
    }
    let pending: i64 = db
        .query_row("SELECT COUNT(*) FROM upload_attempts", [], |row| row.get(0))
        .unwrap();
    assert_eq!(pending, limit as i64, "only the unresolvable rows remain");
    assert!(
        storage.deleted.lock().unwrap().contains(&remote),
        "the resolvable attempt must be reconciled within a few passes"
    );
}

#[tokio::test]
async fn a_growing_backlog_does_not_keep_early_attempts_from_being_revisited() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("vol");
    let storage = Arc::new(AcceptedGeometryPublish::default());
    let vol = Volume::open(&root, storage.clone(), config(1000, 1 << 20)).unwrap();
    let handle = vol.create("/f").unwrap();
    vol.write(handle, 0, b"old").await.unwrap();
    vol.flush(handle).unwrap();
    assert_eq!(
        vol.process_next().await.unwrap().unwrap().outcome,
        UploadOutcome::Confirmed
    );
    let node = vol.stat("/f").unwrap();
    let db = rusqlite::Connection::open(root.join("catalog.db")).unwrap();
    let mut next_idx = 0i64;
    let mut add_row = |count: usize| -> Vec<UploadId> {
        (0..count)
            .map(|_| {
                let upload_id = UploadId::new_random().unwrap();
                let publication_id = UploadId::new_random().unwrap();
                db.execute(
                    "INSERT INTO upload_attempts(upload_id, publication_id, node, version, idx, offset, len,
                                                 block_size, overhead, dispatched)
                     VALUES (?1, ?2, ?3, ?4, ?5, 0, 3, 1048576, 0, 1)",
                    (
                        upload_id.as_bytes().as_slice(),
                        publication_id.as_bytes().as_slice(),
                        node.id as i64,
                        (node.version + 1) as i64,
                        next_idx,
                    ),
                )
                .unwrap();
                next_idx += 1;
                upload_id
            })
            .collect()
    };

    // Four attempts whose lookup fails at first; the oldest one becomes resolvable later.
    let limit = 2usize;
    let early = add_row(4)[0];
    vol.process_deletions(limit).await.unwrap();
    let remote = RemoteRef("accepted-early".into());
    storage
        .accepted
        .lock()
        .unwrap()
        .insert(early, remote.clone());

    // The backlog keeps growing, so every batch stays full.
    for _ in 0..8 {
        add_row(limit);
        vol.process_deletions(limit).await.unwrap();
    }
    assert!(
        storage.deleted.lock().unwrap().contains(&remote),
        "the oldest attempt must be revisited while new rows keep arriving"
    );
}

#[tokio::test]
async fn encrypted_retries_send_identical_stored_bytes() {
    let (_store, key) = new_key("password1");
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(CapturedUploadAttempts::default());
    let root = dir.path().join("vol");
    let vol = Volume::open_encrypted(&root, storage.clone(), config(1000, 1 << 20), &key).unwrap();
    let h = vol.create("/f").unwrap();
    vol.write(h, 0, &secret(300)).await.unwrap();
    vol.flush(h).unwrap();

    assert_eq!(
        vol.process_next().await.unwrap().unwrap().outcome,
        UploadOutcome::Retry
    );
    drop(vol);
    let vol = Volume::open_encrypted(&root, storage.clone(), config(1000, 1 << 20), &key).unwrap();
    assert_eq!(
        vol.process_next().await.unwrap().unwrap().outcome,
        UploadOutcome::Confirmed
    );

    let attempts = storage.attempts.lock().unwrap();
    assert_eq!(attempts.len(), 2);
    assert_eq!(
        attempts[0].0, attempts[1].0,
        "a queued publication must retain its ID across a restart"
    );
    assert_eq!(
        attempts[0].1, attempts[1].1,
        "one queued publication must reuse its encrypted bytes on retry"
    );
}

#[tokio::test]
async fn encrypted_retry_with_changed_part_geometry_uses_new_identities() {
    let (_store, key) = new_key("password1");
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(GeometryUploadAttempts::default());
    let root = dir.path().join("vol");
    let vol = Volume::open_encrypted(&root, storage.clone(), config(1000, 1 << 20), &key).unwrap();
    let h = vol.create("/f").unwrap();
    vol.write(h, 0, &secret(3000)).await.unwrap();
    vol.flush(h).unwrap();

    assert_eq!(
        vol.process_next().await.unwrap().unwrap().outcome,
        UploadOutcome::Retry
    );
    drop(vol);
    let vol = Volume::open_encrypted(&root, storage.clone(), config(500, 1 << 20), &key).unwrap();
    assert_eq!(
        vol.process_next().await.unwrap().unwrap().outcome,
        UploadOutcome::Confirmed
    );

    let attempts = storage.attempts.lock().unwrap();
    assert_eq!(attempts.len(), 10);
    assert_ne!(
        attempts[0].0, attempts[4].0,
        "part zero has a new identity when its range changes"
    );
    assert_ne!(
        attempts[1].0, attempts[5].0,
        "part one has a new identity when its range changes"
    );
    assert_ne!(attempts[0].1, attempts[4].1);
    assert_ne!(attempts[1].1, attempts[5].1);
    assert_eq!(attempts[2].0, attempts[3].0);
    assert_eq!(attempts[2].2, attempts[3].2);
}

#[tokio::test]
async fn accepted_part_with_lost_response_and_changed_geometry_is_queued_for_cleanup() {
    let (_store, key) = new_key("password1");
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(AcceptedGeometryPublish::default());
    let root = dir.path().join("vol");
    let vol = Volume::open_encrypted(&root, storage.clone(), config(1000, 1 << 20), &key).unwrap();
    let h = vol.create("/f").unwrap();
    vol.write(h, 0, &secret(3000)).await.unwrap();
    vol.flush(h).unwrap();

    assert_eq!(
        vol.process_next().await.unwrap().unwrap().outcome,
        UploadOutcome::Retry
    );
    let (lost_id, lost_ref) = storage.lost.lock().unwrap().clone().unwrap();
    drop(vol);

    let vol = Volume::open_encrypted(&root, storage.clone(), config(500, 1 << 20), &key).unwrap();
    assert_eq!(
        vol.process_next().await.unwrap().unwrap().outcome,
        UploadOutcome::Confirmed
    );
    // The lost identity is looked up before any part of the new geometry is sent, and the remote,
    // which holds it, is not sent its bytes again (F05 asks to resolve the original publication
    // before re-sending content; M1 the same for a dispatched part).
    assert!(
        storage.lookups.lock().unwrap().contains(&(lost_id, 3)),
        "retry must reconcile the uncertain identity before using new geometry"
    );
    assert!(
        !storage.attempts.lock().unwrap()[3..]
            .iter()
            .any(|(attempt_id, _, _)| *attempt_id == lost_id),
        "the remote holds the lost part: its bytes must not be sent again"
    );
    assert_eq!(
        vol.stats().unwrap().queue.obsolete_parts,
        3,
        "the accepted part without a response must be recorded as obsolete"
    );

    vol.process_deletions(100).await.unwrap();
    assert!(
        storage.deleted.lock().unwrap().contains(&lost_ref),
        "the accepted part must reach remote cleanup after reconciliation"
    );
}

#[tokio::test]
async fn accepted_prior_generation_part_is_resolved_after_edit_without_reusing_its_id() {
    let (_store, key) = new_key("password1");
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(AcceptedGeometryPublish::default());
    let root = dir.path().join("vol");
    let vol = Volume::open_encrypted(&root, storage.clone(), config(1000, 1 << 20), &key).unwrap();
    let h = vol.create("/f").unwrap();
    vol.write(h, 0, &secret(3000)).await.unwrap();
    vol.flush(h).unwrap();

    assert_eq!(
        vol.process_next().await.unwrap().unwrap().outcome,
        UploadOutcome::Retry
    );
    let (lost_id, lost_ref) = storage.lost.lock().unwrap().clone().unwrap();

    vol.write(h, 0, &vec![0x5a; 3000]).await.unwrap();
    vol.flush(h).unwrap();
    assert_eq!(
        vol.process_next().await.unwrap().unwrap().outcome,
        UploadOutcome::Confirmed
    );
    assert!(
        !storage.attempts.lock().unwrap()[3..]
            .iter()
            .any(|(attempt_id, _, _)| *attempt_id == lost_id),
        "edited bytes must not be sent under the previous generation's identity"
    );

    vol.process_deletions(100).await.unwrap();
    assert!(
        storage.deleted.lock().unwrap().contains(&lost_ref),
        "the previous generation's accepted part must reach remote cleanup"
    );
}

// ---------- failure: nothing pending is silently discarded ----------

#[tokio::test]
async fn failed_uploads_keep_their_data_across_a_restart() {
    let mut fx = Fx::new(1000, 1 << 20);
    fx.put_file("/f", &pattern(1500)).await;
    fx.storage.fail_always(Op::Put, Fault::Permanent);
    assert_eq!(
        fx.vol.process_next().await.unwrap().unwrap().outcome,
        UploadOutcome::Failed
    );
    fx.reopen();
    assert_eq!(
        fx.vol.upload_state("/f").unwrap().unwrap().state,
        JobState::Failed
    );
    let h = fx.vol.open_file("/f").unwrap();
    assert_eq!(fx.vol.read(h, 0, 2000).await.unwrap(), pattern(1500));
    let s = fx.vol.stats().unwrap();
    assert_eq!((s.cache.dirty_bytes, s.queue.failed_bytes), (1500, 1500));
    fx.storage.clear_faults();
    assert_eq!(fx.vol.retry_failed().unwrap(), 1);
    fx.upload_all().await;
}

#[tokio::test]
async fn overwriting_a_file_larger_than_the_cache_fails_clearly_and_keeps_the_published_data() {
    let mut fx = Fx::new(1000, 2000);
    fx.put_file("/big", &pattern(1800)).await;
    fx.upload_all().await;
    fx.put_file("/other", &pattern(1500)).await; // dirty data fills most of the cache
    fx.reopen_with_cold_cache();
    let h = fx.vol.open_file("/big").unwrap();
    // a small edit needs one block only and fits; rewriting everything does not
    assert_eq!(
        kind(fx.vol.write(h, 0, &[9u8; 1800]).await),
        ErrorKind::NoSpace
    );
    assert_eq!(fx.vol.read(h, 0, 1800).await.unwrap(), pattern(1800));
    assert_eq!(fx.vol.stat("/big").unwrap().version, 1);
}

// ---------- reboot safety of unflushed data ----------

fn on_boot(fx: &mut Fx, id: &str) {
    fx.cfg.boot_id = Some(id.into());
    fx.reopen();
}

#[tokio::test]
async fn unflushed_data_is_not_published_after_a_machine_reboot() {
    let mut fx = Fx::new(1000, 1 << 20);
    on_boot(&mut fx, "boot-A");
    let h = fx.put_file("/f", b"good remote data").await;
    fx.upload_all().await;
    fx.vol.write(h, 0, b"BAD?").await.unwrap(); // never flushed: may be zeros after a power loss
    let puts = fx.storage.calls(Op::Put);
    on_boot(&mut fx, "boot-B");
    assert!(
        fx.vol.process_next().await.unwrap().is_none(),
        "nothing may replace the good version"
    );
    assert_eq!(fx.storage.calls(Op::Put), puts);
    assert_eq!(
        fx.vol.upload_state("/f").unwrap().unwrap().state,
        JobState::Unverified
    );
    assert_eq!(
        fx.vol
            .unverified()
            .unwrap()
            .iter()
            .map(|n| n.name.as_str())
            .collect::<Vec<_>>(),
        ["f"]
    );
    assert_eq!(fx.vol.stats().unwrap().queue.unverified, 1);
    // the recovered data is still on disk and readable
    let h = fx.vol.open_file("/f").unwrap();
    assert_eq!(fx.vol.read(h, 0, 20).await.unwrap(), b"BAD? remote data");
}

#[tokio::test]
async fn a_write_after_persisting_pending_data_is_unverified_after_a_reboot() {
    let mut fx = Fx::new(1000, 1 << 20);
    on_boot(&mut fx, "boot-A");
    let h = fx.put_file("/f", b"published data").await;
    fx.upload_all().await;

    fx.vol.write(h, 0, b"first edit").await.unwrap();
    fx.vol.close(h).unwrap();
    fx.vol.persist_pending_writes_to_disk().unwrap();

    let h = fx.vol.open_file("/f").unwrap();
    fx.vol.write(h, 0, b"second edit").await.unwrap();
    fx.vol.close(h).unwrap();
    assert_eq!(
        fx.vol.upload_state("/f").unwrap().unwrap().state,
        JobState::Queued,
        "the reboot check must depend on the unsynced marker"
    );

    on_boot(&mut fx, "boot-B");
    assert_eq!(
        fx.vol.upload_state("/f").unwrap().unwrap().state,
        JobState::Unverified,
        "a later unsynced write must not inherit the earlier persistence"
    );
}

#[tokio::test]
async fn unverified_data_can_be_kept_or_discarded_by_the_user() {
    let mut fx = Fx::new(1000, 1 << 20);
    on_boot(&mut fx, "boot-A");
    let h = fx.put_file("/keep", b"remote one").await;
    fx.put_file("/drop", b"remote two").await;
    fx.upload_all().await;
    fx.vol.write(h, 0, b"LOCAL").await.unwrap();
    let d = fx.vol.open_file("/drop").unwrap();
    fx.vol.write(d, 0, b"junk junk junk").await.unwrap();
    let n = fx.vol.create("/fresh").unwrap();
    fx.vol.write(n, 0, b"never uploaded").await.unwrap();
    on_boot(&mut fx, "boot-B");
    assert_eq!(fx.vol.unverified().unwrap().len(), 3);

    fx.vol.resolve_unverified("/keep", true).unwrap();
    fx.vol.resolve_unverified("/drop", false).unwrap();
    fx.vol.resolve_unverified("/fresh", false).unwrap();
    assert!(fx.vol.unverified().unwrap().is_empty());
    assert_eq!(
        kind(fx.vol.resolve_unverified("/keep", true)),
        ErrorKind::NotFound,
        "already resolved"
    );
    fx.upload_all().await;
    fx.reopen_with_cold_cache();
    let read = |p: &'static str| {
        let (v, p) = (&fx.vol, p);
        async move {
            let h = v.open_file(p).unwrap();
            v.read(h, 0, 100).await.unwrap()
        }
    };
    assert_eq!(read("/keep").await, b"LOCALe one");
    assert_eq!(read("/drop").await, b"remote two");
    assert_eq!(
        fx.vol.stat("/drop").unwrap().size,
        10,
        "size is back to the published one"
    );
    assert_eq!(
        fx.vol.stat("/fresh").unwrap().size,
        0,
        "a never published file is empty again"
    );
}

#[tokio::test]
async fn unflushed_data_is_still_published_after_a_plain_process_restart() {
    let mut fx = Fx::new(1000, 1 << 20);
    on_boot(&mut fx, "boot-A");
    let h = fx.vol.create("/f").unwrap();
    fx.vol
        .write(h, 0, b"survives a crash of the app")
        .await
        .unwrap();
    fx.vol.close(h).unwrap(); // closed but never flushed; a file still open is not complete
    on_boot(&mut fx, "boot-A"); // same boot: the OS still has the data
    assert_eq!(
        fx.vol.upload_state("/f").unwrap().unwrap().state,
        JobState::Queued
    );
    fx.upload_all().await;
}

// ---------- review findings (PR #3) ----------

#[tokio::test]
async fn a_missing_staged_cache_file_fails_the_job_at_once_instead_of_retrying() {
    let fx = Fx::new(1000, 1 << 20);
    fx.put_file("/f", &pattern(500)).await;
    for e in std::fs::read_dir(fx.root().join("cache")).unwrap() {
        let p = e.unwrap().path();
        if p.is_file() {
            std::fs::remove_file(p).unwrap();
        }
    }
    let r = fx.vol.process_next().await.unwrap().unwrap();
    assert_eq!(
        r.outcome,
        UploadOutcome::Failed,
        "a damaged cache is not transient"
    );
    let job = fx.vol.upload_state("/f").unwrap().unwrap();
    assert_eq!((job.state, job.attempts), (JobState::Failed, 1));
    assert!(job.last_error.unwrap().contains("missing"));
}

#[tokio::test]
async fn no_op_writes_and_truncates_do_not_download_or_dirty_the_file() {
    let mut fx = Fx::new(1000, 1 << 20);
    fx.put_file("/f", &pattern(3000)).await;
    fx.upload_all().await;
    fx.reopen_with_cold_cache();
    let h = fx.vol.open_file("/f").unwrap();
    fx.vol.write(h, 10, &[]).await.unwrap();
    fx.vol.truncate(h, 3000).await.unwrap();
    assert_eq!(fx.storage.get_bytes(), 0, "nothing was fetched");
    assert_eq!(fx.vol.stats().unwrap().cache.dirty_bytes, 0);
    assert_eq!(
        fx.vol.upload_state("/f").unwrap().unwrap().state,
        JobState::RemoteConfirmed
    );
}

#[tokio::test]
async fn direct_mode_truncate_to_the_current_size_is_a_no_op() {
    let mut cfg = config(1000, 1 << 20);
    cfg.direct_mode = true;
    let fx = Fx::with_config(cfg);
    let h = fx.put_file("/f", &pattern(2500)).await;
    fx.upload_all().await;
    fx.vol.truncate(h, 2500).await.unwrap();
    assert_eq!(fx.vol.read(h, 0, 10).await.unwrap(), pattern(2500)[..10]);
}

#[tokio::test]
async fn absurd_offsets_and_sizes_are_rejected_without_panicking() {
    let fx = Fx::new(1000, 1 << 20);
    let h = fx.vol.create("/f").unwrap();
    assert_eq!(
        kind(fx.vol.truncate(h, u64::MAX).await),
        ErrorKind::TooLarge
    );
    assert_eq!(
        kind(fx.vol.truncate(h, (1 << 50) + 1).await),
        ErrorKind::TooLarge
    );
    assert_eq!(
        kind(fx.vol.write(h, u64::MAX - 3, &[0u8; 10]).await),
        ErrorKind::TooLarge
    );
    assert_eq!(
        kind(fx.vol.write(h, 1 << 50, &[0u8; 1]).await),
        ErrorKind::TooLarge
    );
    assert_eq!(fx.vol.fstat(h).unwrap().size, 0);
    assert_eq!(fx.vol.stats().unwrap().cache.used, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn remote_concurrency_is_bounded_by_the_configuration() {
    let mut cfg = config(1000, 1 << 22);
    cfg.max_remote_concurrency = 2;
    let fx = Fx::with_config(cfg);
    for i in 0..6 {
        fx.put_file(&format!("/f{i}"), &pattern(900 + i)).await;
    }
    fx.storage.set_latency(Duration::from_millis(30));
    // Both permitted calls must be in flight together before the peak is read.
    fx.storage.rendezvous(Op::Put, 2);
    let reports = fx.vol.run_uploads(6).await.unwrap();
    assert_eq!(reports.len(), 6);
    assert_eq!(
        fx.storage.max_in_flight(Op::Put),
        2,
        "six workers, never more than two remote calls"
    );
}

#[tokio::test]
async fn deletions_that_keep_failing_are_parked_after_ten_attempts() {
    let fx = Fx::new(1000, 1 << 20);
    let h = fx.put_file("/f", b"one").await;
    fx.upload_all().await;
    fx.vol.write(h, 0, b"two").await.unwrap();
    fx.vol.flush(h).unwrap();
    fx.upload_all().await;
    fx.storage.fail_always(Op::Delete, Fault::Transient);
    for _ in 0..10 {
        assert_eq!(fx.vol.process_deletions(10).await.unwrap(), 0);
    }
    assert_eq!(fx.storage.calls(Op::Delete), 10);
    assert_eq!(fx.vol.process_deletions(10).await.unwrap(), 0);
    assert_eq!(fx.storage.calls(Op::Delete), 10, "parked: no more attempts");
    assert_eq!(
        fx.vol.stats().unwrap().queue.obsolete_parts,
        1,
        "still tracked, not forgotten"
    );
    assert_eq!(fx.vol.process_deletions(0).await.unwrap(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_copy_of_the_volume_taken_in_the_middle_of_an_upload_recovers() {
    // copying the files of a running volume is what a crash leaves behind
    let fx = Fx::new(1000, 1 << 20);
    let data = pattern(3500);
    fx.put_file("/f", &data).await;
    fx.storage.hold_each(Op::Put);
    let vol = fx.vol.clone();
    let task = tokio::spawn(async move { vol.process_next().await });
    // These parts go out one at a time (1000 is no multiple of the 256 block). With the third
    // one held, two are recorded and nothing writes the database. A copy beside a commit would
    // hit SQLite's write lock (Windows error 33), which a crash does not leave behind.
    fx.storage.let_through(Op::Put, 2);
    wait_until(|| fx.storage.calls(Op::Put) == 3).await;
    assert_eq!(fx.storage.part_count(), 2, "the upload is half done");
    let crashed = fx.dir.path().join("crashed");
    copy_dir(&fx.root(), &crashed);
    task.abort();
    let _ = task.await;
    fx.storage.let_through(Op::Put, 100);
    let vol = Volume::open(&crashed, fx.storage.clone(), fx.cfg.clone()).unwrap();
    let state = vol.upload_state("/f").unwrap().unwrap().state;
    assert_eq!(
        state,
        JobState::Queued,
        "an upload cut short is queued again"
    );
    for r in vol.run_uploads(1).await.unwrap() {
        assert_eq!(r.outcome, UploadOutcome::Confirmed);
    }
    std::fs::remove_dir_all(crashed.join("cache")).unwrap();
    let vol = Volume::open(&crashed, fx.storage.clone(), fx.cfg.clone()).unwrap();
    let h = vol.open_file("/f").unwrap();
    assert_eq!(vol.read(h, 0, 4000).await.unwrap(), data);
}

fn copy_dir(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let dest = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy_dir(&e.path(), &dest);
        } else {
            std::fs::copy(e.path(), dest).unwrap();
        }
    }
}

#[tokio::test]
async fn plaintext_parts_stay_readable_when_encryption_is_turned_on() {
    let mut fx = Fx::new(1024, 1 << 20);
    fx.put_file("/f", &secret(1500)).await;
    fx.upload_all().await;
    let (_s, key) = new_key("password");
    fx.key = Some(key);
    fx.reopen_with_cold_cache();
    let h = fx.vol.open_file("/f").unwrap();
    assert_eq!(
        fx.vol.read(h, 0, 2000).await.unwrap(),
        secret(1500),
        "old plaintext part"
    );
    fx.vol.write(h, 0, b"new").await.unwrap();
    fx.vol.flush(h).unwrap();
    fx.upload_all().await;
    fx.vol.process_deletions(100).await.unwrap();
    for part in fx.storage.all_parts() {
        assert!(
            !part.windows(10).any(|w| w == &SECRET[..10]),
            "the new version is encrypted"
        );
    }
    fx.reopen_with_cold_cache();
    let h = fx.vol.open_file("/f").unwrap();
    assert_eq!(&fx.vol.read(h, 0, 6).await.unwrap()[..3], b"new");
}

#[tokio::test]
async fn writes_after_a_flush_are_unverified_after_a_reboot_even_though_the_job_is_queued() {
    let mut fx = Fx::new(1000, 1 << 20);
    on_boot(&mut fx, "boot-A");
    let h = fx.put_file("/f", b"good one").await;
    fx.upload_all().await; // remote v1
    fx.vol.write(h, 0, b"aaaa").await.unwrap();
    fx.vol.flush(h).unwrap(); // synced and queued
    fx.vol.write(h, 0, b"BBBB").await.unwrap(); // after the flush: not fsynced
    assert_eq!(
        fx.vol.upload_state("/f").unwrap().unwrap().state,
        JobState::Queued
    );
    let puts = fx.storage.calls(Op::Put);
    on_boot(&mut fx, "boot-B");
    assert_eq!(
        fx.vol.upload_state("/f").unwrap().unwrap().state,
        JobState::Unverified
    );
    assert!(fx.vol.process_next().await.unwrap().is_none());
    assert_eq!(fx.storage.calls(Op::Put), puts);
    assert_eq!(
        fx.vol.stat("/f").unwrap().version,
        1,
        "the remote keeps the previous version"
    );
}

#[tokio::test]
async fn flushed_data_is_still_published_after_a_reboot() {
    let mut fx = Fx::new(1000, 1 << 20);
    on_boot(&mut fx, "boot-A");
    let h = fx.vol.create("/f").unwrap();
    fx.vol.write(h, 0, b"flushed").await.unwrap();
    fx.vol.flush(h).unwrap();
    on_boot(&mut fx, "boot-B");
    assert_eq!(
        fx.vol.upload_state("/f").unwrap().unwrap().state,
        JobState::Queued
    );
    fx.upload_all().await;
}

#[tokio::test]
async fn a_second_flush_clears_the_doubt_again() {
    let mut fx = Fx::new(1000, 1 << 20);
    on_boot(&mut fx, "boot-A");
    let h = fx.vol.create("/f").unwrap();
    fx.vol.write(h, 0, b"one").await.unwrap();
    fx.vol.flush(h).unwrap();
    fx.vol.write(h, 0, b"two").await.unwrap();
    fx.vol.flush(h).unwrap();
    on_boot(&mut fx, "boot-B");
    assert_eq!(
        fx.vol.upload_state("/f").unwrap().unwrap().state,
        JobState::Queued
    );
}

#[tokio::test]
async fn a_partial_write_cannot_resurrect_a_lost_dirty_file_as_zeros() {
    let mut fx = Fx::new(1000, 1 << 20);
    fx.put_file("/f", &pattern(500)).await;
    for e in std::fs::read_dir(fx.root().join("cache")).unwrap() {
        let p = e.unwrap().path();
        if p.is_file() {
            std::fs::remove_file(p).unwrap();
        }
    }
    fx.reopen();
    let h = fx.vol.open_file("/f").unwrap();
    assert_eq!(
        kind(fx.vol.write(h, 10, b"patch").await),
        ErrorKind::Integrity
    );
    assert_eq!(kind(fx.vol.truncate(h, 200).await), ErrorKind::Integrity);
    let r = fx.vol.process_next().await.unwrap().unwrap();
    assert_eq!(
        r.outcome,
        UploadOutcome::Failed,
        "the damaged data is never uploaded"
    );
    assert_eq!(fx.storage.part_count(), 0);
    assert_eq!(fx.vol.stat("/f").unwrap().version, 0);
}
// ---------- review findings (PR #5): snapshots and exports ----------

fn restore_from_export(fx: &Fx, db_copy: &std::path::Path, name: &str) -> Vol {
    let root = fx.dir.path().join(name);
    std::fs::create_dir_all(&root).unwrap();
    std::fs::copy(db_copy, root.join("catalog.db")).unwrap();
    Volume::open(&root, fx.storage.clone(), fx.cfg.clone()).unwrap()
}

#[tokio::test]
async fn an_export_describes_the_published_state_not_pending_extends() {
    let fx = Fx::new(1000, 1 << 20);
    let h = fx.put_file("/f", b"abcd").await;
    fx.upload_all().await;
    fx.vol.write(h, 4, b"efgh").await.unwrap(); // pending, unpublished extension
    assert_eq!(fx.vol.stat("/f").unwrap().size, 8);
    let out = fx.dir.path().join("export.db");
    fx.vol.export_catalog(&out).unwrap();
    let restored = restore_from_export(&fx, &out, "restored");
    assert_eq!(restored.stat("/f").unwrap().size, 4);
    let r = restored.open_file("/f").unwrap();
    assert_eq!(restored.read(r, 0, 100).await.unwrap(), b"abcd");
}

#[tokio::test]
async fn an_export_describes_the_published_state_not_pending_truncates() {
    let fx = Fx::new(1000, 1 << 20);
    let h = fx.put_file("/f", b"abcdefgh").await;
    fx.upload_all().await;
    fx.vol.truncate(h, 4).await.unwrap(); // pending, unpublished shrink
    let out = fx.dir.path().join("export.db");
    fx.vol.export_catalog(&out).unwrap();
    let restored = restore_from_export(&fx, &out, "restored");
    assert_eq!(restored.stat("/f").unwrap().size, 8);
    let r = restored.open_file("/f").unwrap();
    assert_eq!(restored.read(r, 0, 100).await.unwrap(), b"abcdefgh");
}

#[tokio::test]
async fn parts_kept_by_a_retained_snapshot_are_not_deleted_remotely() {
    let fx = Fx::new(1000, 1 << 20);
    let h = fx.put_file("/f", b"version one").await;
    fx.upload_all().await;
    let out = fx.dir.path().join("snapshot.db");
    let taken = fx.vol.export_catalog(&out).unwrap();
    fx.vol.set_snapshot_floor(Some(taken)).unwrap(); // this snapshot is retained remotely
    tokio::time::sleep(Duration::from_millis(5)).await;
    fx.vol.write(h, 0, b"VERSION TWO").await.unwrap();
    fx.vol.flush(h).unwrap();
    fx.upload_all().await; // v1's part is now obsolete, but the snapshot still points at it
    assert_eq!(
        fx.vol.process_deletions(10).await.unwrap(),
        0,
        "kept for the snapshot"
    );
    assert_eq!(fx.vol.stats().unwrap().queue.obsolete_parts, 1);
    // disaster: the local catalog is lost, the snapshot is restored
    let restored = restore_from_export(&fx, &out, "restored");
    let r = restored.open_file("/f").unwrap();
    assert_eq!(restored.read(r, 0, 100).await.unwrap(), b"version one");
    // once a newer snapshot replaces it, the old part can go
    tokio::time::sleep(Duration::from_millis(5)).await;
    let newer = fx.dir.path().join("snapshot2.db");
    let taken2 = fx.vol.export_catalog(&newer).unwrap();
    fx.vol.set_snapshot_floor(Some(taken2)).unwrap();
    assert_eq!(fx.vol.process_deletions(10).await.unwrap(), 1);
}

#[tokio::test]
async fn a_retained_snapshot_protects_shared_obsolete_remote_refs() {
    let fx = Fx::new(1024, 1 << 20);
    let a1 = vec![b'A'; 1024];
    let b1 = vec![b'B'; 1024];
    let a2 = vec![b'a'; 1024];
    let b2 = vec![b'b'; 1024];
    let mut first = a1.clone();
    first.extend_from_slice(&b1);
    let h = fx.put_file("/f", &first).await;
    fx.upload_all().await;

    fx.vol.write(h, 0, &a2).await.unwrap();
    fx.vol.flush(h).unwrap();
    fx.upload_all().await;

    let snapshot = fx.dir.path().join("snapshot-v2.db");
    let floor = fx.vol.export_catalog(&snapshot).unwrap();
    fx.vol.set_snapshot_floor(Some(floor)).unwrap();
    let snapshot_db = rusqlite::Connection::open(&snapshot).unwrap();
    let snapshot_b: String = snapshot_db
        .query_row(
            "SELECT remote_ref FROM parts WHERE version = 2 AND idx = 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let current_db = rusqlite::Connection::open(fx.root().join("catalog.db")).unwrap();
    let obsolete_b: String = current_db
        .query_row(
            "SELECT remote_ref FROM parts WHERE version = 1 AND idx = 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(obsolete_b, snapshot_b, "v2 reuses B's remote document");

    fx.vol.write(h, 1024, &b2).await.unwrap();
    fx.vol.flush(h).unwrap();
    fx.upload_all().await;

    let deletes_before = fx.storage.calls(Op::Delete);
    assert_eq!(
        fx.vol.process_deletions(10).await.unwrap(),
        1,
        "only the unreferenced old A document can be deleted"
    );
    assert_eq!(fx.storage.calls(Op::Delete), deletes_before + 1);

    let restored = restore_from_export(&fx, &snapshot, "restored-v2");
    let restored_file = restored.open_file("/f").unwrap();
    let mut expected = a2;
    expected.extend_from_slice(&b1);
    assert_eq!(
        restored.read(restored_file, 0, 2048).await.unwrap(),
        expected
    );

    let latest_snapshot = fx.dir.path().join("snapshot-v3.db");
    let latest_floor = fx.vol.export_catalog(&latest_snapshot).unwrap();
    fx.vol.set_snapshot_floor(Some(latest_floor)).unwrap();
    let deletes_before = fx.storage.calls(Op::Delete);
    assert_eq!(
        fx.vol.process_deletions(10).await.unwrap(),
        1,
        "the shared B document is deleted once after every retained snapshot moves past it"
    );
    assert_eq!(fx.storage.calls(Op::Delete), deletes_before + 1);
}

#[tokio::test]
async fn a_clock_rollback_cannot_delete_parts_referenced_by_a_retained_snapshot() {
    let fx = Fx::new(1000, 1 << 20);
    let h = fx.put_file("/f", b"version one").await;
    fx.upload_all().await;
    let snapshot = fx.dir.path().join("future-snapshot.db");
    let taken = fx.vol.export_catalog(&snapshot).unwrap();
    // Model a clock rollback: a retained snapshot's persisted generation is still ahead of
    // this process's wall-clock retirement timestamp.
    fx.vol
        .set_snapshot_floor(Some(taken.saturating_add(60_000)))
        .unwrap();

    fx.vol.write(h, 0, b"VERSION TWO").await.unwrap();
    fx.vol.flush(h).unwrap();
    fx.upload_all().await;
    assert_eq!(
        fx.vol.process_deletions(10).await.unwrap(),
        0,
        "a part referenced by the retained catalog must not be deleted"
    );
    let restored = restore_from_export(&fx, &snapshot, "rollback-restored");
    let handle = restored.open_file("/f").unwrap();
    assert_eq!(restored.read(handle, 0, 100).await.unwrap(), b"version one");
}

// ---------- latency of small files ----------

#[tokio::test]
async fn creating_writing_and_closing_small_files_issues_no_disk_flush() {
    let fx = Fx::new(1 << 20, 1 << 24);
    let before = fx.vol.sync_counters();
    for i in 0..5 {
        let h = fx.vol.create(&format!("/f{i}")).unwrap();
        fx.vol.write(h, 0, &pattern(4096)).await.unwrap();
        fx.vol.close(h).unwrap();
    }
    assert_eq!(fx.vol.sync_counters(), before, "close is not an fsync");
}

#[tokio::test]
async fn an_explicit_flush_costs_one_fsync_and_one_durable_commit() {
    let fx = Fx::new(1 << 20, 1 << 24);
    let h = fx.vol.create("/f").unwrap();
    fx.vol.write(h, 0, &pattern(4096)).await.unwrap();
    let before = fx.vol.sync_counters();
    fx.vol.flush(h).unwrap();
    let after = fx.vol.sync_counters();
    assert_eq!(after.file_fsyncs - before.file_fsyncs, 1);
    assert_eq!(after.durable_commits - before.durable_commits, 1);
}

#[tokio::test]
async fn writes_after_a_flush_cost_one_durable_commit_per_flush_cycle() {
    let fx = Fx::new(1 << 20, 1 << 24);
    let h = fx.vol.create("/f").unwrap();
    fx.vol.write(h, 0, b"a").await.unwrap();
    fx.vol.flush(h).unwrap();
    let before = fx.vol.sync_counters();
    for i in 0..10u64 {
        fx.vol.write(h, i, b"b").await.unwrap();
    }
    let after = fx.vol.sync_counters();
    assert_eq!(
        after.durable_commits - before.durable_commits,
        1,
        "only the first write re-flags the data"
    );
    assert_eq!(after.file_fsyncs, before.file_fsyncs);
}

#[tokio::test]
async fn the_uploader_syncs_each_file_once_off_the_write_path() {
    let fx = Fx::new(1 << 20, 1 << 24);
    for i in 0..4 {
        let h = fx.vol.create(&format!("/f{i}")).unwrap();
        // different bytes per file: identical ones would be one upload and three references
        fx.vol.write(h, 0, &[i; 1000]).await.unwrap();
        fx.vol.close(h).unwrap();
    }
    let before = fx.vol.sync_counters();
    fx.upload_all().await;
    let after = fx.vol.sync_counters();
    assert_eq!(after.file_fsyncs - before.file_fsyncs, 4);
    assert_eq!(
        after.durable_commits - before.durable_commits,
        8,
        "four cache syncs and two durable journal commits per part attempt"
    );
}

#[tokio::test]
async fn closed_but_never_synced_data_is_unverified_after_a_reboot() {
    let mut fx = Fx::new(1000, 1 << 20);
    on_boot(&mut fx, "boot-A");
    let h = fx.vol.create("/f").unwrap();
    fx.vol.write(h, 0, b"closed, not synced").await.unwrap();
    fx.vol.close(h).unwrap();
    assert_eq!(
        fx.vol.upload_state("/f").unwrap().unwrap().state,
        JobState::Queued
    );
    on_boot(&mut fx, "boot-B");
    assert_eq!(
        fx.vol.upload_state("/f").unwrap().unwrap().state,
        JobState::Unverified
    );
}

#[tokio::test]
async fn data_the_uploader_already_synced_survives_a_reboot_as_queued() {
    let mut fx = Fx::new(1000, 1 << 20);
    on_boot(&mut fx, "boot-A");
    let h = fx.vol.create("/f").unwrap();
    fx.vol.write(h, 0, b"abc").await.unwrap();
    fx.vol.close(h).unwrap();
    fx.storage.fail_always(Op::Put, Fault::Transient); // the upload starts (and syncs) but cannot finish
    assert_eq!(
        fx.vol.process_next().await.unwrap().unwrap().outcome,
        UploadOutcome::Retry
    );
    on_boot(&mut fx, "boot-B");
    assert_eq!(
        fx.vol.upload_state("/f").unwrap().unwrap().state,
        JobState::Queued
    );
}

/// Timing probe, not a gate: `cargo test --release -p telefs-core --test volume small_file_latency -- --ignored --nocapture`
#[tokio::test]
#[ignore = "timing probe"]
async fn small_file_latency() {
    let fx = Fx::new(1 << 20, 1 << 28);
    let n = 40;
    let data = pattern(4096);
    let t = std::time::Instant::now();
    for i in 0..n {
        let h = fx.vol.create(&format!("/f{i}")).unwrap();
        fx.vol.write(h, 0, &data).await.unwrap();
        fx.vol.close(h).unwrap();
    }
    let per = t.elapsed().as_secs_f64() * 1000.0 / f64::from(n);
    println!("create+write(4 KiB)+close: {per:.1} ms per file");
    let t = std::time::Instant::now();
    for i in 0..n {
        let h = fx.vol.open_file(&format!("/f{i}")).unwrap();
        fx.vol.write(h, 0, b"x").await.unwrap();
        fx.vol.flush(h).unwrap();
        fx.vol.close(h).unwrap();
    }
    let per = t.elapsed().as_secs_f64() * 1000.0 / f64::from(n);
    println!("open+write(1 byte)+flush+close: {per:.1} ms per file");
}

// ---------- times, attributes and directory handles ----------

#[tokio::test]
async fn times_can_be_set_and_are_kept_by_flush_close_and_upload() {
    let fx = Fx::new(1000, 1 << 20);
    let h = fx.vol.create("/f").unwrap();
    fx.vol.write(h, 0, b"data").await.unwrap();
    fx.vol
        .set_times(h, Some(1_000), Some(2_000), Some(3_000))
        .unwrap();
    let n = fx.vol.fstat(h).unwrap();
    assert_eq!((n.ctime_ms, n.mtime_ms, n.atime_ms), (1_000, 2_000, 3_000));
    fx.vol.set_times(h, None, Some(5_000), None).unwrap();
    let n = fx.vol.fstat(h).unwrap();
    assert_eq!(
        (n.ctime_ms, n.mtime_ms, n.atime_ms),
        (1_000, 5_000, 3_000),
        "None leaves a time alone"
    );
    fx.vol.flush(h).unwrap();
    fx.vol.close(h).unwrap();
    fx.upload_all().await;
    let n = fx.vol.stat("/f").unwrap();
    assert_eq!((n.ctime_ms, n.mtime_ms, n.atime_ms), (1_000, 5_000, 3_000));
    let h = fx.vol.open_file("/f").unwrap();
    fx.vol.write(h, 0, b"x").await.unwrap();
    let n = fx.vol.fstat(h).unwrap();
    assert!(n.mtime_ms > 5_000, "a new write is a new modification");
    assert_eq!(n.ctime_ms, 1_000);
}

#[tokio::test]
async fn times_and_the_read_only_flag_survive_export_and_restore() {
    let fx = Fx::new(1000, 1 << 20);
    let h = fx.put_file("/f", b"abcd").await;
    fx.vol.set_times(h, Some(11), Some(22), Some(33)).unwrap();
    fx.vol.set_readonly(h, true).unwrap();
    fx.vol.mkdir("/d").unwrap();
    let d = fx.vol.open_dir("/d").unwrap();
    fx.vol.set_times(d, Some(44), Some(55), Some(66)).unwrap();
    fx.upload_all().await;
    let out = fx.dir.path().join("export.db");
    fx.vol.export_catalog(&out).unwrap();
    let restored = restore_from_export(&fx, &out, "restored");
    let f = restored.stat("/f").unwrap();
    assert_eq!(
        (f.ctime_ms, f.mtime_ms, f.atime_ms, f.readonly),
        (11, 22, 33, true)
    );
    let d = restored.stat("/d").unwrap();
    assert_eq!((d.ctime_ms, d.mtime_ms, d.atime_ms), (44, 55, 66));
    assert!(!fx.vol.stat("/d").unwrap().readonly);
}

#[tokio::test]
async fn set_times_on_a_deleted_node_is_not_found() {
    let fx = Fx::new(1000, 1 << 20);
    let h = fx.vol.create("/f").unwrap();
    fx.vol.delete("/f").unwrap();
    assert_eq!(
        kind(fx.vol.set_times(h, Some(1), None, None)),
        ErrorKind::NotFound
    );
}

#[tokio::test]
async fn a_directory_handle_keeps_working_after_the_directory_is_renamed() {
    let fx = Fx::new(1000, 1 << 20);
    fx.vol.mkdir("/a").unwrap();
    let h = fx.vol.open_dir("/a").unwrap();
    fx.vol.create("/a/f").unwrap();
    fx.vol.mkdir("/dest").unwrap();
    fx.vol.rename("/a", "/dest/b", false).unwrap(); // another handle moves it
    assert_eq!(fx.vol.fstat(h).unwrap().name, "b");
    let names: Vec<_> = fx
        .vol
        .list_handle(h)
        .unwrap()
        .into_iter()
        .map(|n| n.name)
        .collect();
    assert_eq!(names, ["f"]);
    let id = fx.vol.node_id(h).unwrap();
    assert_eq!(fx.vol.stat_id(id).unwrap().name, "b");
    assert_eq!(fx.vol.list_id(id).unwrap().len(), 1);
    fx.vol.set_times(h, None, Some(7), None).unwrap();
    fx.vol.flush(h).unwrap();
    fx.vol.close(h).unwrap();
    assert_eq!(kind(fx.vol.list_handle(h)), ErrorKind::BadHandle);
}

#[tokio::test]
async fn directory_handles_reject_file_operations_and_notice_deletion() {
    let fx = Fx::new(1000, 1 << 20);
    fx.vol.mkdir("/a").unwrap();
    fx.vol.create("/file").unwrap();
    assert_eq!(kind(fx.vol.open_dir("/file")), ErrorKind::NotADirectory);
    let h = fx.vol.open_dir("/a").unwrap();
    assert_eq!(kind(fx.vol.read(h, 0, 1).await), ErrorKind::IsADirectory);
    assert_eq!(
        kind(fx.vol.write(h, 0, b"x").await),
        ErrorKind::IsADirectory
    );
    let f = fx.vol.open_file("/file").unwrap();
    assert_eq!(kind(fx.vol.list_handle(f)), ErrorKind::NotADirectory);
    fx.vol.delete("/a").unwrap();
    assert_eq!(kind(fx.vol.list_handle(h)), ErrorKind::NotFound);
    assert_eq!(kind(fx.vol.fstat(h)), ErrorKind::NotFound);
    fx.vol.close(h).unwrap();
}

#[tokio::test]
async fn truncates_after_a_flush_are_unverified_after_a_reboot() {
    let mut fx = Fx::new(1000, 1 << 20);
    on_boot(&mut fx, "boot-A");
    let h = fx.put_file("/f", b"abcdefgh").await;
    fx.upload_all().await;
    fx.vol.truncate(h, 4).await.unwrap();
    fx.vol.flush(h).unwrap();
    fx.vol.truncate(h, 2).await.unwrap(); // after the flush: not fsynced
    on_boot(&mut fx, "boot-B");
    assert_eq!(
        fx.vol.upload_state("/f").unwrap().unwrap().state,
        JobState::Unverified
    );
    assert_eq!(fx.vol.stat("/f").unwrap().version, 1);
}

/// F11: a gap in a file that lives only in RAM reads as zeros. A write past the end leaves a
/// stretch that never had bytes; the upload must send it as zeros, not fail on a cache file that
/// a RAM-only file never created.
#[tokio::test]
async fn a_gap_in_a_file_kept_in_ram_uploads_as_zeros() {
    let mut cfg = config(1 << 20, 1 << 20);
    cfg.staging_limit = Some(1 << 20);
    cfg.memory_staging = true;
    cfg.read_cache = false;
    let mut fx = Fx::with_config(cfg);
    let h = fx.vol.create("/sparse").unwrap();
    fx.vol.write(h, 3000, b"tail").await.unwrap();
    // RAM-only bytes are queued by a flush but not made durable, so the flush says so (F01)
    assert_eq!(fx.vol.flush(h).unwrap_err().kind(), ErrorKind::Io);
    let before = fx.vol.read(h, 0, 3004).await.unwrap();
    assert!(
        before[..3000].iter().all(|&b| b == 0) && &before[3000..] == b"tail",
        "a gap reads as zeros before the upload too"
    );
    fx.upload_all().await;
    fx.reopen_with_cold_cache();
    let h = fx.vol.open_file("/sparse").unwrap();
    let data = fx.vol.read(h, 0, 3004).await.unwrap();
    assert_eq!(data.len(), 3004);
    assert!(
        data[..3000].iter().all(|&b| b == 0),
        "the gap reads as zeros"
    );
    assert_eq!(&data[3000..], b"tail");
}

/// F29: a cache file that lost the bytes of a block the index still names is repaired by the next
/// fetch of that block; the read after it is served from the cache, with no remote fetch.
#[tokio::test]
async fn a_cache_file_that_lost_a_block_is_repaired_by_the_next_fetch() {
    let mut fx = Fx::new(1000, 1 << 20);
    let data = pattern(1000);
    fx.put_file("/f", &data).await;
    fx.upload_all().await;
    fx.reopen();
    let h = fx.vol.open_file("/f").unwrap();
    assert_eq!(fx.vol.read(h, 0, 1000).await.unwrap(), data);
    fx.reopen();
    // only the cache files lose their bytes; the index keeps naming their blocks
    for e in std::fs::read_dir(fx.root().join("cache")).unwrap() {
        std::fs::remove_file(e.unwrap().path()).unwrap();
    }
    let h = fx.vol.open_file("/f").unwrap();
    assert_eq!(fx.vol.read(h, 0, 1000).await.unwrap(), data);
    fx.reopen();
    let h = fx.vol.open_file("/f").unwrap();
    let gets = fx.storage.calls(Op::Get);
    assert_eq!(fx.vol.read(h, 0, 1000).await.unwrap(), data);
    assert_eq!(
        fx.storage.calls(Op::Get),
        gets,
        "the repaired blocks are read from the cache, not from the remote"
    );
}

/// A caller that gives up on a drain (a timeout, or another worker's error) must not leave the
/// job claimed: nothing would ever pick it up again while the drive stays open.
#[tokio::test]
async fn a_drain_that_is_dropped_mid_upload_leaves_the_job_claimable() {
    let fx = Fx::new(1024, 1 << 20);
    let h = fx.put_file("/a.bin", &[7; 100]).await;
    fx.vol.close(h).unwrap();
    fx.storage.close_gate(Op::Put);
    let vol = fx.vol.clone();
    let drain = tokio::spawn(async move { vol.run_uploads(1).await });
    while fx.storage.calls(Op::Put) == 0 {
        tokio::task::yield_now().await;
    }
    drain.abort();
    assert!(drain.await.is_err(), "the drain was dropped");
    fx.storage.open_gate(Op::Put);

    fx.vol.run_uploads(1).await.unwrap();

    let stats = fx.vol.stats().unwrap().queue;
    assert_eq!((stats.uploading, stats.pending_bytes), (0, 0), "{stats:?}");
}

/// A dispatched part keeps its journaled size. Reopened with a smaller part size, that size is
/// larger than the whole upload byte budget: it is sent alone instead of waiting for ever.
#[tokio::test]
async fn a_dispatched_part_larger_than_the_reopened_byte_budget_is_still_uploaded() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("vol");
    let storage = Arc::new(MemoryStorage::new());
    let mut before = config(4096, 1 << 20);
    before.max_remote_concurrency = 1;
    let vol = Volume::open(&root, storage.clone(), before.clone()).unwrap();
    let h = vol.create("/f").unwrap();
    vol.write(h, 0, &[7; 4096]).await.unwrap();
    vol.flush(h).unwrap();
    vol.close(h).unwrap();
    storage.fail_next(Op::Put, 1, Fault::Transient);
    assert_eq!(
        vol.process_next().await.unwrap().unwrap().outcome,
        UploadOutcome::Retry
    );
    drop(vol);

    let mut after = before;
    after.part_size = 1024;
    let vol = Volume::open(&root, storage.clone(), after).unwrap();
    let report = tokio::time::timeout(Duration::from_secs(10), vol.process_next())
        .await
        .expect("the dispatched part never got its byte permits")
        .unwrap()
        .expect("the job is due");

    assert_eq!(report.outcome, UploadOutcome::Confirmed);
    let h = vol.open_file("/f").unwrap();
    assert_eq!(vol.read(h, 0, 4096).await.unwrap(), [7; 4096]);
}

/// A folder channel's view is written while the person, or sync, may be renaming or deleting the
/// folder: it must never bring the old folder back.
#[test]
fn a_folder_view_follows_its_folder_instead_of_the_name_it_had() {
    let fx = Fx::new(1024, 1 << 20);
    let folder = fx.vol.mkdir("/Phone").unwrap();
    let root = || -> Vec<String> {
        let nodes = fx.vol.list("/").unwrap();
        nodes.into_iter().map(|node| node.name).collect()
    };
    fx.vol.rename("/Phone", "/Mobile", false).unwrap();

    let name = fx
        .vol
        .replace_readonly_remote_view(folder.id, "Telegram", &[], &[])
        .unwrap();

    assert_eq!(name, "Mobile");
    assert_eq!(root(), ["Mobile"]);
    assert!(fx.vol.stat("/Mobile/Telegram").unwrap().readonly);

    fx.vol
        .remove_readonly_remote_tree("/Mobile/Telegram")
        .unwrap();
    fx.vol.delete("/Mobile").unwrap();
    assert_eq!(
        kind(
            fx.vol
                .replace_readonly_remote_view(folder.id, "Telegram", &[], &[])
        ),
        ErrorKind::NotFound
    );
    assert!(root().is_empty());
}

// ---------- copies interrupted before the application closed the file ----------

fn assert_waits_for_the_user(fx: &Fx, path: &str) {
    assert_eq!(
        fx.vol.upload_state(path).unwrap().unwrap().state,
        JobState::Unverified
    );
}

#[tokio::test]
async fn a_file_still_open_when_the_process_died_is_not_uploaded() {
    let mut fx = Fx::new(1000, 1 << 20);
    let h = fx.vol.create("/f").unwrap();
    fx.vol.truncate(h, 3000).await.unwrap(); // preallocated by the copy
    fx.vol.write(h, 0, &pattern(100)).await.unwrap();
    fx.reopen();
    assert_waits_for_the_user(&fx, "/f");
    assert!(fx.vol.process_next().await.unwrap().is_none());
    assert_eq!(fx.storage.calls(Op::Put), 0);
    // nothing is lost, and the user may still publish what arrived
    let h = fx.vol.open_file("/f").unwrap();
    assert_eq!(fx.vol.read(h, 0, 100).await.unwrap(), pattern(100));
    fx.vol.resolve_unverified("/f", true).unwrap();
    fx.upload_all().await;
    fx.reopen();
    assert!(fx.vol.unverified().unwrap().is_empty());
}

#[tokio::test]
async fn a_file_only_preallocated_and_still_open_at_death_is_not_uploaded() {
    let mut fx = Fx::new(1000, 1 << 20);
    let h = fx.vol.create("/f").unwrap();
    fx.vol.truncate(h, 3000).await.unwrap();
    fx.reopen();
    assert_waits_for_the_user(&fx, "/f");
}

#[tokio::test]
async fn a_queued_file_reopened_and_half_rewritten_at_death_is_not_uploaded() {
    let mut fx = Fx::new(1000, 1 << 20);
    let h = fx.put_file("/f", b"first version").await;
    fx.vol.close(h).unwrap();
    let h = fx.vol.open_file("/f").unwrap();
    fx.vol.write(h, 0, b"half").await.unwrap();
    fx.reopen();
    assert_waits_for_the_user(&fx, "/f");
}

#[tokio::test]
async fn closing_one_of_two_writers_does_not_clear_the_other() {
    let mut fx = Fx::new(1000, 1 << 20);
    let a = fx.vol.create("/f").unwrap();
    let b = fx.vol.open_file("/f").unwrap();
    fx.vol.write(a, 0, b"aaaa").await.unwrap();
    fx.vol.write(b, 4, b"bbbb").await.unwrap();
    fx.vol.close(a).unwrap();
    fx.reopen();
    assert_waits_for_the_user(&fx, "/f");
}

#[tokio::test]
async fn a_forced_release_of_a_writer_leaves_the_file_waiting_for_the_user() {
    for memory in [false, true] {
        let mut cfg = common::config(1000, 1 << 20);
        cfg.memory_staging = memory;
        let fx = Fx::with_config(cfg);
        let h = fx.vol.create("/f").unwrap();
        fx.vol.write(h, 0, b"partial").await.unwrap();
        fx.vol.abandon(h).unwrap();
        assert_waits_for_the_user(&fx, "/f");
        assert!(fx.vol.process_next().await.unwrap().is_none(), "{memory}");
        assert_eq!(fx.storage.calls(Op::Put), 0);
        let h = fx.vol.open_file("/f").unwrap();
        assert_eq!(fx.vol.read(h, 0, 7).await.unwrap(), b"partial");
    }
}

#[tokio::test]
async fn files_the_application_closed_or_flushed_still_upload_after_a_restart_or_release() {
    let mut fx = Fx::new(1000, 1 << 20);
    let closed = fx.vol.create("/closed").unwrap();
    fx.vol.write(closed, 0, b"done").await.unwrap();
    fx.vol.close(closed).unwrap();
    let flushed = fx.put_file("/flushed", b"done").await;
    fx.vol.abandon(flushed).unwrap();
    let cleaned = fx.vol.create("/cleaned").unwrap();
    fx.vol.write(cleaned, 0, b"done").await.unwrap();
    fx.vol.finish_writes(cleaned).unwrap(); // the application closed it
    fx.vol.abandon(cleaned).unwrap();
    let empty = fx.vol.create("/empty").unwrap();
    fx.vol.truncate(empty, 10).await.unwrap();
    fx.vol.truncate(empty, 0).await.unwrap();
    fx.vol.close(empty).unwrap();
    fx.reopen();
    assert!(fx.vol.unverified().unwrap().is_empty());
    fx.upload_all().await;
    for path in ["/closed", "/flushed", "/cleaned", "/empty"] {
        assert_eq!(fx.vol.stat(path).unwrap().version, 1, "{path}");
    }
}

#[tokio::test]
async fn another_handle_does_not_queue_a_file_in_the_middle_of_a_copy() {
    for memory in [false, true] {
        let mut cfg = common::config(1000, 1 << 20);
        cfg.memory_staging = memory;
        let fx = Fx::with_config(cfg);
        let writer = fx.vol.create("/f").unwrap();
        fx.vol.write(writer, 0, b"half").await.unwrap();

        let reader = fx.vol.open_file("/f").unwrap();
        assert_eq!(fx.vol.flush(reader).is_err(), memory);
        fx.vol.close(reader).unwrap();
        let reader = fx.vol.open_file("/f").unwrap();
        fx.vol.abandon(reader).unwrap();
        let second = fx.vol.open_file("/f").unwrap();
        fx.vol.write(second, 4, b"more").await.unwrap();
        fx.vol.close(second).unwrap();

        assert_eq!(
            fx.vol.upload_state("/f").unwrap().unwrap().state,
            JobState::Staged,
            "{memory}"
        );
        assert!(fx.vol.process_next().await.unwrap().is_none());

        fx.vol.close(writer).unwrap();
        assert_eq!(
            fx.vol.upload_state("/f").unwrap().unwrap().state,
            JobState::Queued
        );
    }
}

#[tokio::test]
async fn imported_chat_files_keep_their_size_through_an_export_and_restore() {
    let fx = Fx::new(1024, 1 << 20);
    let bytes = b"stored in Telegram already";
    let remote = fx
        .storage
        .put_part(bytes.len() as u64, std::io::Cursor::new(bytes.to_vec()))
        .await
        .unwrap();
    fx.vol
        .replace_readonly_remote_tree(
            "/Archive",
            &[],
            &[RemoteViewFile {
                path: "notes.txt".into(),
                size: bytes.len() as u64,
                remote,
            }],
        )
        .unwrap();

    let restored = fx.dir.path().join("restored");
    std::fs::create_dir(&restored).unwrap();
    fx.vol.export_catalog(&restored.join("catalog.db")).unwrap();
    let vol = Volume::open(&restored, fx.storage.clone(), fx.cfg.clone()).unwrap();

    let file = vol.stat("/Archive/notes.txt").unwrap();
    assert_eq!(file.size, bytes.len() as u64);
    let handle = vol.open_file("/Archive/notes.txt").unwrap();
    assert_eq!(vol.read(handle, 0, 100).await.unwrap(), bytes);
}

#[tokio::test]
async fn a_remote_view_read_is_cached_and_not_downloaded_again() {
    let fx = Fx::new(1024, 1 << 20);
    let bytes: Vec<u8> = (0..3000u32).map(|i| i as u8).collect();
    let remote = fx
        .storage
        .put_part(bytes.len() as u64, std::io::Cursor::new(bytes.clone()))
        .await
        .unwrap();
    fx.vol
        .replace_readonly_remote_tree(
            "/Archive",
            &[],
            &[RemoteViewFile {
                path: "photo.jpg".into(),
                size: bytes.len() as u64,
                remote,
            }],
        )
        .unwrap();
    let handle = fx.vol.open_file("/Archive/photo.jpg").unwrap();
    assert_eq!(fx.vol.read(handle, 0, 1024).await.unwrap(), bytes[..1024]);
    let first = fx.storage.calls(Op::Get);
    assert_eq!(fx.vol.read(handle, 10, 100).await.unwrap(), bytes[10..110]);
    assert_eq!(fx.vol.read(handle, 0, 1024).await.unwrap(), bytes[..1024]);
    assert_eq!(fx.storage.calls(Op::Get), first, "downloaded again");
    assert_eq!(fx.vol.read(handle, 0, 5000).await.unwrap(), bytes);
}

/// Small sequential reads of an imported file must not fetch the same block again when the read
/// cache keeps nothing, whether it is turned off or has no room.
#[tokio::test]
async fn a_remote_view_read_without_cache_does_not_download_the_same_block_again() {
    let mut off = config(1024, 1 << 20);
    off.read_cache = false;
    for (case, cfg) in [("cache off", off), ("cache full", config(1024, 1))] {
        let fx = Fx::with_config(cfg);
        let bytes: Vec<u8> = (0..3000u32).map(|i| i as u8).collect();
        let remote = fx
            .storage
            .put_part(bytes.len() as u64, std::io::Cursor::new(bytes.clone()))
            .await
            .unwrap();
        fx.vol
            .replace_readonly_remote_tree(
                "/Archive",
                &[],
                &[RemoteViewFile {
                    path: "photo.jpg".into(),
                    size: bytes.len() as u64,
                    remote,
                }],
            )
            .unwrap();
        let handle = fx.vol.open_file("/Archive/photo.jpg").unwrap();
        for at in [0, 64, 128, 192] {
            let read = fx.vol.read(handle, at as u64, 64).await.unwrap();
            assert_eq!(read, bytes[at..at + 64], "{case}");
        }
        assert_eq!(fx.storage.calls(Op::Get), 1, "{case}: downloaded again");
    }
}

#[tokio::test]
async fn pause_all_also_holds_the_files_that_arrive_later() {
    let mut fx = Fx::new(1000, 1 << 20);
    fx.put_file("/one.bin", &pattern(2000)).await;
    assert_eq!(fx.vol.pause_all_uploads().unwrap(), 1);

    fx.put_file("/two.bin", &pattern(3000)).await;
    fx.reopen();
    fx.put_file("/three.bin", &pattern(100)).await;
    assert!(fx.vol.run_uploads(3).await.unwrap().is_empty());
    assert!(
        fx.vol
            .upload_progress(0)
            .unwrap()
            .0
            .iter()
            .all(|file| file.state == telefs_core::volume::UploadFileState::Paused)
    );

    assert_eq!(fx.vol.resume_all_uploads().unwrap(), 3);
    fx.put_file("/four.bin", &pattern(100)).await;
    assert_eq!(fx.vol.run_uploads(4).await.unwrap().len(), 4);
}

#[tokio::test(start_paused = true)]
async fn cancel_all_refuses_the_rest_of_an_arriving_copy_until_it_goes_quiet() {
    let fx = Fx::new(1000, 1 << 20);
    fx.put_file("/sent.bin", &pattern(100)).await;
    fx.upload_all().await;
    fx.vol.admit_arrival().unwrap();
    fx.put_file("/queued.bin", &pattern(100)).await;

    assert_eq!(fx.vol.cancel_all_uploads().unwrap(), 1);

    assert_eq!(kind(fx.vol.admit_arrival()), ErrorKind::Cancelled);
    // every refused attempt keeps the copy refused
    for _ in 0..3 {
        tokio::time::advance(Duration::from_secs(8)).await;
        assert_eq!(kind(fx.vol.admit_arrival()), ErrorKind::Cancelled);
    }
    tokio::time::advance(Duration::from_secs(11)).await;
    fx.vol.admit_arrival().unwrap();
    fx.vol.stat("/sent.bin").unwrap();
    assert_eq!(kind(fx.vol.stat("/queued.bin")), ErrorKind::NotFound);
}

#[tokio::test(start_paused = true)]
async fn cancel_all_with_nothing_arriving_refuses_nothing() {
    let fx = Fx::new(1000, 1 << 20);
    fx.vol.admit_arrival().unwrap();
    fx.put_file("/queued.bin", &pattern(100)).await;
    tokio::time::advance(Duration::from_secs(11)).await;

    assert_eq!(fx.vol.cancel_all_uploads().unwrap(), 1);
    fx.vol.admit_arrival().unwrap();
}

#[tokio::test]
async fn cancel_all_drops_a_file_still_being_created_and_ends_the_pause() {
    let fx = Fx::new(1000, 1 << 20);
    fx.put_file("/queued.bin", &pattern(100)).await;
    fx.vol.pause_all_uploads().unwrap();
    let arriving = fx.vol.create("/arriving.bin").unwrap();

    fx.vol.cancel_all_uploads().unwrap();

    assert_eq!(
        kind(fx.vol.write(arriving, 0, &pattern(100)).await),
        ErrorKind::NotFound
    );
    let _ = fx.vol.close(arriving);
    assert_eq!(kind(fx.vol.stat("/arriving.bin")), ErrorKind::NotFound);
    fx.put_file("/later.bin", &pattern(100)).await;
    assert_eq!(fx.vol.run_uploads(2).await.unwrap().len(), 1);
}

/// Regression: "confirmed today" was the number of finished upload jobs, and a job goes away with
/// its file, or back to the queue when the file is edited.
#[tokio::test]
async fn deleting_sent_files_does_not_lower_the_confirmed_count() {
    let fx = Fx::new(1000, 1 << 20);
    fx.put_file("/a.bin", &pattern(100)).await;
    fx.put_file("/b.bin", &pattern(100)).await;
    fx.upload_all().await;
    assert_eq!(fx.vol.confirmed_since(0).unwrap(), 2);

    fx.vol.delete("/a.bin").unwrap();
    assert_eq!(fx.vol.confirmed_since(0).unwrap(), 2, "after a delete");
    assert_eq!(
        fx.vol.upload_progress(0).unwrap().1,
        2,
        "in the progress reply"
    );

    let handle = fx.vol.open_file("/b.bin").unwrap();
    fx.vol.write(handle, 0, b"new").await.unwrap();
    fx.vol.close(handle).unwrap();
    assert_eq!(fx.vol.confirmed_since(0).unwrap(), 2, "while an edit waits");
    fx.upload_all().await;
    assert_eq!(
        fx.vol.confirmed_since(0).unwrap(),
        2,
        "a file sent again counts once"
    );
    fx.vol.delete("/b.bin").unwrap();
    assert_eq!(fx.vol.confirmed_since(0).unwrap(), 2, "everything deleted");

    assert_eq!(
        fx.vol.confirmed_since(i64::MAX).unwrap(),
        0,
        "what was sent before the day began is not today's"
    );
}
