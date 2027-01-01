//! Earlier versions of a file (docs/rust/VERSIONS.md): what is kept, and above all that no message
//! a file or a version still needs is ever deleted.

mod common;

use common::*;
use std::collections::BTreeSet;
use telefs_core::catalog::NodeId;
use telefs_core::crypto::{KdfParams, MemoryKeyStore, create_key};
use telefs_core::error::ErrorKind;
use telefs_core::storage::Op;
use telefs_core::volume::{Applied, VersionEntry, VersionRules, Volume};

const PART: u64 = 1024;
const DAY_MS: i64 = 24 * 3600 * 1000;
const MINUTE_MS: i64 = 60 * 1000;

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

/// Versions on, one for every change.
fn rules() -> VersionRules {
    VersionRules {
        on: true,
        minutes_apart: 0,
        ..VersionRules::default()
    }
}

fn fx_with(rules: VersionRules) -> Fx {
    let fx = Fx::new(PART, 1 << 20);
    fx.vol.set_version_rules(&rules).unwrap();
    fx
}

fn fx() -> Fx {
    fx_with(rules())
}

async fn write(vol: &Vol, path: &str, data: &[u8]) {
    let h = match vol.open_file(path) {
        Ok(h) => h,
        Err(_) => vol.create(path).unwrap(),
    };
    vol.truncate(h, 0).await.unwrap();
    vol.write(h, 0, data).await.unwrap();
    vol.close(h).unwrap();
}

/// Write and confirm on the remote.
async fn save(fx: &Fx, path: &str, data: &[u8]) {
    write(&fx.vol, path, data).await;
    fx.upload_all().await;
}

async fn bytes(vol: &Vol, id: NodeId) -> Vec<u8> {
    let h = vol.open_id(id).unwrap();
    let size = vol.fstat(h).unwrap().size as usize;
    let data = vol.read(h, 0, size).await.unwrap();
    vol.close(h).unwrap();
    data.to_vec()
}

async fn read(vol: &Vol, path: &str) -> Vec<u8> {
    bytes(vol, vol.stat(path).unwrap().id).await
}

fn of(vol: &Vol, path: &str) -> Vec<VersionEntry> {
    vol.versions(vol.stat(path).unwrap().id).unwrap()
}

/// The contents of the versions of `path`, newest first.
async fn kept(vol: &Vol, path: &str) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    for version in of(vol, path) {
        out.push(bytes(vol, version.id).await);
    }
    out
}

/// Make every version `by` ms older.
fn age(vol: &Vol, by: i64) {
    for version in vol.all_versions().unwrap() {
        let h = vol.open_id(version.id).unwrap();
        let then = version.saved_ms - by;
        vol.set_times(h, Some(then), Some(then), None).unwrap();
        vol.close(h).unwrap();
    }
}

/// Release what is due and delete it from the remote, as the agent does on its ticks.
async fn collect(vol: &Vol) {
    vol.purge_tombstones().unwrap();
    while vol.process_deletions(100).await.unwrap() > 0 {}
}

// ---------- what is kept ----------

#[tokio::test]
async fn off_by_default_an_edit_keeps_nothing() {
    let fx = Fx::new(PART, 1 << 20);
    let defaults = fx.vol.version_rules().unwrap();
    assert!(!defaults.on);
    assert_eq!(
        (defaults.per_file, defaults.minutes_apart, defaults.days),
        (20, 5, 30)
    );
    assert_eq!(defaults.max_bytes, None);
    assert!(defaults.folders.is_empty() && !defaults.count_renames);
    let ignored: BTreeSet<String> = ["log", "tmp", "temp"].map(String::from).into();
    assert_eq!(defaults.ignored, ignored);

    save(&fx, "/a.txt", b"one").await;
    save(&fx, "/a.txt", b"two").await;

    assert!(fx.vol.all_versions().unwrap().is_empty());
    assert_eq!(fx.vol.list("/").unwrap().len(), 1);
}

#[tokio::test]
async fn an_edit_keeps_the_replaced_content_without_uploading_again() {
    let mut fx = fx();
    let first = pattern(1500);
    save(&fx, "/a.txt", &first).await;
    let puts = fx.storage.calls(Op::Put);

    save(&fx, "/a.txt", b"second").await;

    assert_eq!(
        fx.storage.calls(Op::Put),
        puts + 1,
        "only the new content is sent"
    );
    let versions = of(&fx.vol, "/a.txt");
    assert_eq!(versions.len(), 1);
    assert_eq!(
        (versions[0].name.as_str(), versions[0].path.as_str()),
        ("a.txt", "/a.txt")
    );
    assert_eq!((versions[0].size, versions[0].change), (1500, None));

    save(&fx, "/a.txt", b"third").await;
    let versions = of(&fx.vol, "/a.txt");
    assert_eq!(versions.len(), 2);
    assert_eq!((versions[0].size, versions[0].change), (6, Some(6 - 1500)));

    collect(&fx.vol).await;
    fx.reopen_with_cold_cache();
    assert_eq!(kept(&fx.vol, "/a.txt").await, [b"second".to_vec(), first]);
    assert_eq!(read(&fx.vol, "/a.txt").await, b"third");
}

#[tokio::test]
async fn identical_content_makes_no_version() {
    let fx = fx();
    save(&fx, "/a.txt", &pattern(1500)).await;
    save(&fx, "/a.txt", &pattern(1500)).await;

    assert!(fx.vol.all_versions().unwrap().is_empty());
}

#[tokio::test]
async fn the_minimum_time_keeps_the_older_content_and_skips_the_ones_between() {
    let fx = fx_with(VersionRules {
        minutes_apart: 5,
        ..rules()
    });
    for data in [&b"one"[..], b"two", b"three", b"four"] {
        save(&fx, "/a.txt", data).await;
    }
    assert_eq!(kept(&fx.vol, "/a.txt").await, [b"one".to_vec()]);

    age(&fx.vol, 6 * MINUTE_MS);
    save(&fx, "/a.txt", b"five").await;

    assert_eq!(
        kept(&fx.vol, "/a.txt").await,
        [b"four".to_vec(), b"one".to_vec()]
    );
}

/// The newest version already holds what is being replaced: it counts from now, or it would expire
/// as if that content had left the file long ago.
#[tokio::test]
async fn content_the_newest_version_already_holds_counts_from_when_it_was_replaced() {
    let fx = fx_with(VersionRules {
        minutes_apart: 5,
        ..rules()
    });
    // back to "one" too soon for a version: the file and the newest version are alike
    for data in [&b"one"[..], b"two", b"one"] {
        save(&fx, "/a.txt", data).await;
    }
    age(&fx.vol, 29 * DAY_MS);

    save(&fx, "/a.txt", b"three").await;

    assert_eq!(kept(&fx.vol, "/a.txt").await, [b"one".to_vec()]);
    assert_eq!(fx.vol.expire_versions(now_ms() + 2 * DAY_MS).unwrap(), 0);
}

#[tokio::test]
async fn restoring_keeps_todays_content_when_an_old_version_already_holds_it() {
    let fx = fx_with(VersionRules {
        minutes_apart: 5,
        ..rules()
    });
    save(&fx, "/a.txt", b"first").await;
    save(&fx, "/a.txt", b"today").await;
    age(&fx.vol, 6 * MINUTE_MS);
    save(&fx, "/a.txt", b"other").await;
    save(&fx, "/a.txt", b"today").await;
    age(&fx.vol, 29 * DAY_MS);
    let first = of(&fx.vol, "/a.txt")[1].id;

    fx.vol.restore_version(first).unwrap();
    assert_eq!(fx.vol.expire_versions(now_ms() + 2 * DAY_MS).unwrap(), 1);

    assert_eq!(kept(&fx.vol, "/a.txt").await, [b"today".to_vec()]);
}

#[tokio::test]
async fn ignored_types_and_other_folders_are_left_alone() {
    let fx = fx();
    for path in ["/a.log", "/b.TMP", "/c.temp"] {
        save(&fx, path, b"one").await;
        save(&fx, path, b"two").await;
    }
    assert!(fx.vol.all_versions().unwrap().is_empty());

    // included by choice
    fx.vol
        .set_version_rules(&VersionRules {
            ignored: BTreeSet::new(),
            ..rules()
        })
        .unwrap();
    save(&fx, "/a.log", b"three").await;
    assert_eq!(fx.vol.all_versions().unwrap().len(), 1);

    fx.vol.mkdir("/in").unwrap();
    fx.vol.mkdir("/in/deep").unwrap();
    fx.vol.mkdir("/out").unwrap();
    let chosen = vec![fx.vol.stat("/in").unwrap().id];
    fx.vol
        .set_version_rules(&VersionRules {
            folders: chosen.clone(),
            ..rules()
        })
        .unwrap();
    assert_eq!(fx.vol.version_rules().unwrap().folders, chosen);
    for path in ["/in/deep/f.txt", "/out/f.txt"] {
        save(&fx, path, b"one").await;
        save(&fx, path, b"two").await;
    }
    assert_eq!(of(&fx.vol, "/in/deep/f.txt")[0].path, "/in/deep/f.txt");
    assert!(of(&fx.vol, "/out/f.txt").is_empty());
}

#[tokio::test]
async fn content_never_confirmed_is_never_a_version() {
    let fx = fx();
    write(&fx.vol, "/new.txt", b"draft").await;
    write(&fx.vol, "/new.txt", b"draft two").await;
    fx.upload_all().await;
    assert!(fx.vol.all_versions().unwrap().is_empty());

    write(&fx.vol, "/new.txt", b"edit one").await;
    write(&fx.vol, "/new.txt", b"edit two").await;
    fx.upload_all().await;

    assert_eq!(kept(&fx.vol, "/new.txt").await, [b"draft two".to_vec()]);
}

/// A program that saves by writing beside the file and renaming over it.
#[tokio::test]
async fn a_save_by_replace_keeps_the_replaced_file() {
    let fx = fx();
    save(&fx, "/doc.txt", b"old").await;
    write(&fx.vol, "/doc.part", b"new").await;
    fx.vol.rename("/doc.part", "/doc.txt", true).unwrap();
    fx.upload_all().await;
    assert_eq!(kept(&fx.vol, "/doc.txt").await, [b"old".to_vec()]);
    assert_eq!(of(&fx.vol, "/doc.txt")[0].path, "/doc.txt");

    // saved again without a change, sent before and after the rename
    write(&fx.vol, "/doc.part", b"new").await;
    fx.vol.rename("/doc.part", "/doc.txt", true).unwrap();
    fx.upload_all().await;
    save(&fx, "/doc.part", b"new").await;
    fx.vol.rename("/doc.part", "/doc.txt", true).unwrap();

    assert_eq!(kept(&fx.vol, "/doc.txt").await, [b"old".to_vec()]);
    assert_eq!(fx.vol.all_versions().unwrap().len(), 1);
}

// ---------- limits ----------

#[tokio::test]
async fn the_limit_per_file_removes_the_oldest_first() {
    let fx = fx_with(VersionRules {
        per_file: 2,
        ..rules()
    });
    for data in [&b"1"[..], b"22", b"333", b"4444"] {
        save(&fx, "/a.txt", data).await;
    }

    assert_eq!(
        kept(&fx.vol, "/a.txt").await,
        [b"333".to_vec(), b"22".to_vec()]
    );
}

#[tokio::test]
async fn the_limit_of_space_removes_the_oldest_first() {
    let fx = fx_with(VersionRules {
        max_bytes: Some(25),
        ..rules()
    });
    for data in [b"version-01", b"version-02", b"version-03", b"version-04"] {
        save(&fx, "/a.txt", data).await;
    }

    assert_eq!(
        kept(&fx.vol, "/a.txt").await,
        [b"version-03".to_vec(), b"version-02".to_vec()]
    );
}

#[tokio::test]
async fn turning_it_off_keeps_what_exists_until_it_expires() {
    let fx = fx();
    save(&fx, "/a.txt", b"one").await;
    save(&fx, "/a.txt", b"two").await;
    fx.vol
        .set_version_rules(&VersionRules {
            on: false,
            ..rules()
        })
        .unwrap();

    save(&fx, "/a.txt", b"three").await;

    assert_eq!(kept(&fx.vol, "/a.txt").await, [b"one".to_vec()]);
    assert_eq!(fx.vol.expire_versions(now_ms() + 29 * DAY_MS).unwrap(), 0);
    assert_eq!(fx.vol.expire_versions(now_ms() + 31 * DAY_MS).unwrap(), 1);
    assert!(fx.vol.all_versions().unwrap().is_empty());
}

// ---------- restore and delete ----------

#[tokio::test]
async fn restoring_puts_the_content_back_and_keeps_todays_as_a_version() {
    let mut fx = fx();
    let first = pattern(2 * PART as usize + 5);
    save(&fx, "/a.txt", &first).await;
    save(&fx, "/a.txt", b"two").await;
    let puts = fx.storage.calls(Op::Put);

    let node = fx.vol.restore_version(of(&fx.vol, "/a.txt")[0].id).unwrap();

    assert_eq!(node.id, fx.vol.stat("/a.txt").unwrap().id);
    assert_eq!(read(&fx.vol, "/a.txt").await, first);
    assert_eq!(
        kept(&fx.vol, "/a.txt").await,
        [b"two".to_vec(), first.clone()]
    );
    fx.upload_all().await;
    assert_eq!(fx.storage.calls(Op::Put), puts, "nothing is sent again");

    // also with the option off: today's content is never thrown away
    fx.vol
        .set_version_rules(&VersionRules {
            on: false,
            ..rules()
        })
        .unwrap();
    fx.vol.restore_version(of(&fx.vol, "/a.txt")[0].id).unwrap();
    assert_eq!(kept(&fx.vol, "/a.txt").await[0], first);

    collect(&fx.vol).await;
    fx.reopen_with_cold_cache();
    assert_eq!(read(&fx.vol, "/a.txt").await, b"two");
}

#[tokio::test]
async fn restoring_is_refused_while_the_file_has_unconfirmed_changes() {
    let fx = fx();
    save(&fx, "/a.txt", b"one").await;
    save(&fx, "/a.txt", b"two").await;
    write(&fx.vol, "/a.txt", b"three").await;
    let version = of(&fx.vol, "/a.txt")[0].id;

    let refused = fx.vol.restore_version(version).unwrap_err();

    assert_eq!(refused.kind(), ErrorKind::AlreadyExists);
    assert_eq!(read(&fx.vol, "/a.txt").await, b"three");
    fx.upload_all().await;
    assert_eq!(
        kept(&fx.vol, "/a.txt").await,
        [b"two".to_vec(), b"one".to_vec()]
    );
}

#[tokio::test]
async fn emptying_the_bin_removes_the_versions_of_the_files_in_it() {
    let fx = fx();
    fx.vol.set_trash_days(30).unwrap();
    save(&fx, "/a.txt", b"one").await;
    save(&fx, "/a.txt", b"two").await;

    fx.vol.delete("/a.txt").unwrap();
    assert_eq!(fx.vol.all_versions().unwrap().len(), 1, "kept in the bin");
    fx.vol.restore(fx.vol.trash().unwrap()[0].id).unwrap();
    assert_eq!(kept(&fx.vol, "/a.txt").await, [b"one".to_vec()]);

    fx.vol.delete("/a.txt").unwrap();
    fx.vol.empty_trash().unwrap();
    assert!(fx.vol.all_versions().unwrap().is_empty());
}

#[tokio::test]
async fn emptying_the_bin_leaves_the_versions_that_a_file_of_that_name_still_uses() {
    let fx = fx();
    fx.vol.set_trash_days(30).unwrap();
    save(&fx, "/a.txt", b"one").await;
    save(&fx, "/a.txt", b"two").await;
    fx.vol.delete("/a.txt").unwrap();
    save(&fx, "/a.txt", b"another").await;

    fx.vol.empty_trash().unwrap();

    assert_eq!(kept(&fx.vol, "/a.txt").await, [b"one".to_vec()]);
}

#[tokio::test]
async fn with_the_bin_off_versions_wait_and_bring_a_deleted_file_back() {
    let mut fx = fx();
    fx.vol.mkdir("/docs").unwrap();
    save(&fx, "/docs/a.txt", b"one").await;
    save(&fx, "/docs/a.txt", b"two").await;
    fx.vol.delete("/docs/a.txt").unwrap();
    fx.vol.delete("/docs").unwrap();
    collect(&fx.vol).await;
    fx.reopen_with_cold_cache();

    let versions = fx.vol.all_versions().unwrap();
    assert_eq!(versions.len(), 1);
    fx.vol.restore_version(versions[0].id).unwrap();

    assert_eq!(read(&fx.vol, "/docs/a.txt").await, b"one");
}

#[tokio::test]
async fn versions_follow_a_renamed_file() {
    let fx = fx();
    save(&fx, "/a.txt", b"one").await;
    save(&fx, "/a.txt", b"two").await;

    fx.vol.rename("/a.txt", "/b.txt", false).unwrap();
    save(&fx, "/a.txt", b"unrelated").await;

    assert_eq!(kept(&fx.vol, "/b.txt").await, [b"one".to_vec()]);
    assert_eq!(of(&fx.vol, "/b.txt")[0].path, "/a.txt");
    assert!(of(&fx.vol, "/a.txt").is_empty());
}

#[tokio::test]
async fn a_rename_counts_only_when_asked() {
    let fx = fx_with(VersionRules {
        count_renames: true,
        ..rules()
    });
    save(&fx, "/c.txt", b"x").await;

    fx.vol.rename("/c.txt", "/d.txt", false).unwrap();

    let versions = of(&fx.vol, "/d.txt");
    assert_eq!(versions.len(), 1);
    assert_eq!(
        (versions[0].name.as_str(), versions[0].path.as_str()),
        ("c.txt", "/c.txt")
    );
    assert_eq!(kept(&fx.vol, "/d.txt").await, [b"x".to_vec()]);
}

#[tokio::test]
async fn a_version_is_deleted_for_good_and_one_moved_out_is_an_ordinary_file() {
    let fx = fx();
    fx.vol.set_trash_days(30).unwrap();
    for data in [&b"1"[..], b"22", b"333", b"4444"] {
        save(&fx, "/a.txt", data).await;
    }
    let versions = of(&fx.vol, "/a.txt");
    let file = fx.vol.stat("/a.txt").unwrap().id;
    assert_eq!(
        fx.vol.delete_version(file).unwrap_err().kind(),
        ErrorKind::NotFound,
        "a file is not a version"
    );

    fx.vol.delete_version(versions[0].id).unwrap();
    // as a person in Explorer would
    fx.vol.delete_id(versions[1].id).unwrap();
    assert!(fx.vol.trash().unwrap().is_empty());
    assert_eq!(of(&fx.vol, "/a.txt").len(), 1);

    let last = fx.vol.stat_id(versions[2].id).unwrap();
    fx.vol
        .rename(&format!("/.Versions/{}", last.name), "/rescued.txt", false)
        .unwrap();
    assert!(fx.vol.all_versions().unwrap().is_empty());
    assert_eq!(fx.vol.expire_versions(now_ms() + 400 * DAY_MS).unwrap(), 0);
    assert_eq!(read(&fx.vol, "/rescued.txt").await, b"1");
}

// ---------- no message in use is ever deleted ----------

#[tokio::test]
async fn a_message_is_deleted_only_when_no_file_or_version_uses_it() {
    let mut fx = fx();
    let first = pattern(700);
    save(&fx, "/a.txt", &first).await;
    save(&fx, "/a.txt", &pattern(900)).await;

    fx.vol.delete("/a.txt").unwrap();
    collect(&fx.vol).await;
    assert_eq!(fx.storage.calls(Op::Delete), 1, "only the last content");
    fx.reopen_with_cold_cache();
    let versions = fx.vol.all_versions().unwrap();
    assert_eq!(bytes(&fx.vol, versions[0].id).await, first);

    fx.vol.delete_version(versions[0].id).unwrap();
    collect(&fx.vol).await;
    assert_eq!(fx.storage.calls(Op::Delete), 2);
}

#[tokio::test]
async fn a_retained_backup_keeps_the_messages_of_a_removed_version() {
    let fx = fx();
    save(&fx, "/a.txt", b"one").await;
    save(&fx, "/a.txt", b"two").await;
    let dir = fx.dir.path().join("restored");
    std::fs::create_dir(&dir).unwrap();
    let taken = fx.vol.export_catalog(&dir.join("catalog.db")).unwrap();
    fx.vol.set_snapshot_floor(Some(taken)).unwrap();

    let version = of(&fx.vol, "/a.txt")[0].id;
    fx.vol.delete_version(version).unwrap();
    fx.vol.delete("/a.txt").unwrap();
    collect(&fx.vol).await;
    assert_eq!(fx.storage.calls(Op::Delete), 0);

    let restored = Volume::open(&dir, fx.storage.clone(), fx.cfg.clone()).unwrap();
    assert_eq!(kept(&restored, "/a.txt").await, [b"one".to_vec()]);
    assert_eq!(read(&restored, "/a.txt").await, b"two");

    fx.vol.set_snapshot_floor(None).unwrap();
    collect(&fx.vol).await;
    assert_eq!(fx.storage.calls(Op::Delete), 2);
}

#[tokio::test]
async fn encrypted_versions_are_readable_and_restorable() {
    let cheap = KdfParams {
        memory_kib: 8,
        iterations: 1,
        parallelism: 1,
    };
    let key = create_key(&MemoryKeyStore::new(), "password1", cheap).unwrap();
    let mut fx = Fx::encrypted(PART, 1 << 20, key);
    fx.vol.set_version_rules(&rules()).unwrap();
    let first = pattern(2 * PART as usize + 9);
    save(&fx, "/a.txt", &first).await;
    save(&fx, "/a.txt", b"two").await;

    collect(&fx.vol).await;
    fx.reopen_with_cold_cache();
    assert_eq!(kept(&fx.vol, "/a.txt").await, std::slice::from_ref(&first));
    fx.vol.restore_version(of(&fx.vol, "/a.txt")[0].id).unwrap();
    fx.upload_all().await;
    fx.reopen_with_cold_cache();

    assert_eq!(read(&fx.vol, "/a.txt").await, first);
}

#[tokio::test]
async fn a_version_of_a_bundled_file_survives_the_rewriting_of_its_bundle() {
    let mut fx = Fx::new(32 << 20, 1 << 30);
    fx.vol.set_bundle_limit(1 << 20);
    fx.vol.set_version_rules(&rules()).unwrap();
    for (path, byte, len) in [("/a", 1, 300), ("/b", 2, 5000), ("/c", 3, 5000)] {
        write(&fx.vol, path, &vec![byte; len]).await;
    }
    fx.vol.run_uploads(2).await.unwrap();
    assert_eq!(fx.storage.calls(Op::Put), 1, "one shared document");
    save(&fx, "/a", b"new").await;

    // most of the document dies: it is rewritten around the version
    fx.vol.delete("/b").unwrap();
    fx.vol.delete("/c").unwrap();
    collect(&fx.vol).await;
    collect(&fx.vol).await;
    assert_eq!(fx.storage.calls(Op::Put), 3, "the document was rewritten");

    fx.reopen_with_cold_cache();
    assert_eq!(kept(&fx.vol, "/a").await, [vec![1u8; 300]]);
}

// ---------- sync ----------

#[tokio::test]
async fn versions_reach_the_other_pc_before_the_content_that_replaced_them() {
    let a = fx();
    let dir = tempfile::tempdir().unwrap();
    let b = Volume::open(&dir.path().join("vol"), a.storage.clone(), a.cfg.clone()).unwrap();
    let mut revision = 0;
    save(&a, "/a.txt", b"one").await;
    let mut publish = |uids: &mut Vec<String>| {
        loop {
            let pending = a.vol.sync_pending().unwrap();
            if pending.is_empty() {
                return;
            }
            for record in pending {
                revision += 1;
                a.vol.sync_sent(&record, revision).unwrap();
                assert_eq!(b.sync_apply(&record, revision).unwrap(), Applied::Done);
                uids.push(record.uid);
            }
        }
    };
    publish(&mut Vec::new());
    save(&a, "/a.txt", b"two").await;

    let mut sent = Vec::new();
    publish(&mut sent);

    let file = a.vol.uid(a.vol.stat("/a.txt").unwrap().id).unwrap();
    let version = sent.iter().position(|u| u.starts_with("version:")).unwrap();
    let content = sent.iter().position(|u| *u == file).unwrap();
    assert!(version < content, "{sent:?}");
    assert_eq!(kept(&b, "/a.txt").await, [b"one".to_vec()]);
    // this PC never chose any rules: it removes nothing, and deletes nothing in use
    assert_eq!(b.expire_versions(now_ms() + 400 * DAY_MS).unwrap(), 0);
    collect(&b).await;
    assert_eq!(a.storage.calls(Op::Delete), 0);
    assert_eq!(kept(&b, "/a.txt").await, [b"one".to_vec()]);
}

/// Both edit the same file before reading each other, and so both make the versions folder.
#[tokio::test]
async fn two_pcs_that_edit_at_once_keep_both_edits_and_share_one_versions_folder() {
    let a = fx();
    let dir = tempfile::tempdir().unwrap();
    let b = Volume::open(&dir.path().join("vol"), a.storage.clone(), a.cfg.clone()).unwrap();
    b.set_version_rules(&rules()).unwrap();
    let pcs = [(&a.vol, "A"), (&b, "B")];
    let mut log = Vec::new();
    let mut read_to = [0, 0];
    save(&a, "/a.txt", b"zero").await;
    // first A alone, so that both start from one file; then both at once, twice to settle
    for round in 0..4 {
        if round == 1 {
            save(&a, "/a.txt", b"from a").await;
            write(&b, "/a.txt", b"from b").await;
        }
        for (pc, (vol, _)) in pcs.iter().enumerate() {
            vol.run_uploads(2).await.unwrap();
            loop {
                let pending = vol.sync_pending().unwrap();
                if pending.is_empty() {
                    break;
                }
                for record in pending {
                    let revision = log.len() as i64 + 1;
                    vol.sync_sent(&record, revision).unwrap();
                    log.push((pc, record));
                }
            }
        }
        for (pc, (vol, me)) in pcs.iter().enumerate() {
            for (at, (from, record)) in log.iter().enumerate().skip(read_to[pc]) {
                if *from != pc {
                    vol.sync_merge(record, at as i64 + 1, pcs[*from].1, me)
                        .unwrap();
                }
            }
            read_to[pc] = log.len();
        }
    }

    for (vol, me) in pcs {
        collect(vol).await;
        let mut contents = Vec::new();
        for version in vol.all_versions().unwrap() {
            contents.push(bytes(vol, version.id).await);
        }
        assert_eq!(contents, [b"zero".to_vec(), b"zero".to_vec()], "{me}");
        let folders = vol.list("/").unwrap();
        let folders = folders.iter().filter(|n| n.name.starts_with(".Versions"));
        assert_eq!(folders.count(), 1, "{me}");
        assert_eq!(read(vol, "/a.txt").await, b"from a", "{me}");
        assert_eq!(
            read(vol, "/a (conflict from B).txt").await,
            b"from b",
            "{me}"
        );
    }
}
