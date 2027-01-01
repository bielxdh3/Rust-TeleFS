//! A crash (a panic at a hook point) around the commits that create and restore versions.

use super::*;
use crate::storage::{MemoryStorage, Op};

type Vol = Volume<MemoryStorage>;

struct Fx {
    dir: tempfile::TempDir,
    storage: Arc<MemoryStorage>,
}

impl Fx {
    /// Open the volume as a new process would.
    fn open(&self) -> Vol {
        let cfg = VolumeConfig {
            part_size: 1024,
            block_size: 256,
            purge_grace: Duration::ZERO,
            queue: QueueConfig {
                retry_base: Duration::ZERO,
                max_attempts: 4,
            },
            ..VolumeConfig::default()
        };
        Volume::open(&self.dir.path().join("vol"), self.storage.clone(), cfg).unwrap()
    }
}

async fn save(v: &Vol, data: &[u8]) {
    write(v, data).await;
    v.run_uploads(1).await.unwrap();
}

async fn write(v: &Vol, data: &[u8]) {
    let h = match v.open_file("/f") {
        Ok(h) => h,
        Err(_) => v.create("/f").unwrap(),
    };
    v.truncate(h, 0).await.unwrap();
    v.write(h, 0, data).await.unwrap();
    v.close(h).unwrap();
}

async fn bytes(v: &Vol, id: NodeId) -> Vec<u8> {
    let h = v.open_id(id).unwrap();
    let data = v.read(h, 0, 4096).await.unwrap();
    v.close(h).unwrap();
    data.to_vec()
}

async fn setup() -> (Fx, Vol) {
    let fx = Fx {
        dir: tempfile::tempdir().unwrap(),
        storage: Arc::new(MemoryStorage::new()),
    };
    let v = fx.open();
    v.set_version_rules(&VersionRules {
        on: true,
        minutes_apart: 0,
        ..VersionRules::default()
    })
    .unwrap();
    save(&v, b"one").await;
    (fx, v)
}

async fn a_crash_of_an_upload_at(point: &'static str) {
    let (fx, v) = setup().await;
    write(&v, b"two").await;
    v.set_hook(move |p| {
        if p == point {
            panic!("simulated crash");
        }
    });
    assert!(v.run_uploads(1).await.is_err());
    drop(v);

    let v = fx.open();
    v.run_uploads(1).await.unwrap();
    v.purge_tombstones().unwrap();
    while v.process_deletions(100).await.unwrap() > 0 {}

    let file = v.stat("/f").unwrap().id;
    let versions = v.versions(file).unwrap();
    assert_eq!(versions.len(), 1, "{point}: exactly one version");
    assert_eq!(bytes(&v, versions[0].id).await, b"one", "{point}");
    assert_eq!(bytes(&v, file).await, b"two", "{point}");
    assert_eq!(fx.storage.calls(Op::Delete), 0, "{point}");
}

#[tokio::test]
async fn a_crash_before_the_publish_commits_loses_neither_content() {
    a_crash_of_an_upload_at("upload.publish").await;
}

#[tokio::test]
async fn a_crash_after_the_publish_commits_loses_neither_content() {
    a_crash_of_an_upload_at("upload.published").await;
}

#[tokio::test]
async fn a_crash_after_a_restore_commits_shows_the_restored_content() {
    let (fx, v) = setup().await;
    save(&v, b"two").await;
    let file = v.stat("/f").unwrap().id;
    let version = v.versions(file).unwrap()[0].id;
    v.set_hook(|p| {
        if p == "version.restored" {
            panic!("simulated crash");
        }
    });
    let crashed =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| v.restore_version(version)));
    assert!(crashed.is_err());
    drop(v);

    let v = fx.open();
    v.purge_tombstones().unwrap();
    while v.process_deletions(100).await.unwrap() > 0 {}

    assert_eq!(bytes(&v, file).await, b"one");
    let newest = v.versions(file).unwrap()[0].id;
    assert_eq!(bytes(&v, newest).await, b"two");
    assert_eq!(fx.storage.calls(Op::Delete), 0);
}

fn sql(v: &Vol, statement: &str) {
    v.inner
        .db
        .with(|c| Ok(c.execute_batch(statement)?))
        .unwrap();
}

fn text(v: &Vol, query: &str) -> String {
    v.inner
        .db
        .with(|c| Ok(c.query_row(query, [], |r| r.get(0))?))
        .unwrap()
}

/// 50,000 versions of the files of a folder of 50,000: publishing one file must not read them all.
/// While it publishes, none of the other files' versions can be read: a pass over all of them fails
/// whatever the machine's speed.
#[tokio::test]
async fn publishing_with_50_000_versions_does_not_read_them_all() {
    let fx = Fx {
        dir: tempfile::tempdir().unwrap(),
        storage: Arc::new(MemoryStorage::new()),
    };
    let v = fx.open();
    v.set_version_rules(&VersionRules {
        on: true,
        minutes_apart: 0,
        ..VersionRules::default()
    })
    .unwrap();
    v.mkdir("/f").unwrap();
    let write_file = async |data: &[u8]| {
        let h = match v.open_file("/f/file0.txt") {
            Ok(h) => h,
            Err(_) => v.create("/f/file0.txt").unwrap(),
        };
        v.truncate(h, 0).await.unwrap();
        v.write(h, 0, data).await.unwrap();
        v.close(h).unwrap();
    };
    write_file(b"one").await;
    v.run_uploads(1).await.unwrap();
    write_file(b"two").await;
    v.run_uploads(1).await.unwrap();

    // 50,000 more files beside it, each with a version made like the real one
    let folder = v.stat("/f").unwrap().id;
    let root = v.version_folders().unwrap()[0];
    let owner = v.uid(v.stat("/f/file0.txt").unwrap().id).unwrap();
    let made = text(&v, "SELECT uid FROM nodes WHERE uid LIKE 'version:%'");
    let tag = &made[8..24];
    sql(
        &v,
        &format!(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 50000)
             INSERT INTO nodes(parent, name, name_key, kind, size, mtime, ctime, atime, version, uid)
             SELECT {folder}, 'file' || i || '.txt', 'FILE' || i || '.TXT', 1, 3, 1, 1, 1, 1,
                    printf('%032x', i) FROM n;
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 50000)
             INSERT INTO nodes(parent, name, name_key, kind, size, mtime, ctime, atime, version,
                               readonly, uid)
             SELECT {root}, 'file' || i || ' [t].txt', 'FILE' || i || ' [T].TXT', 1, 3,
                    {now}, 1, 1, 1, 1,
                    replace(replace(replace(replace('{made}', '{tag}', printf('%016x', i)),
                        '{owner}', printf('%032x', i)),
                        'file0.txt', 'file' || i || '.txt'),
                        'FILE0.TXT', 'FILE' || i || '.TXT') FROM n;",
            now = now_ms(),
        ),
    );

    write_file(b"three").await;
    // their names are `file<i> [t].txt`, which no version this volume made is called
    let others = format!("parent = {root} AND name LIKE '% [t].txt'");
    sql(
        &v,
        &format!("UPDATE nodes SET size = 'unread' WHERE {others}"),
    );
    let started = Instant::now();
    let sent = v
        .run_uploads(1)
        .await
        .map(|all| all.iter().map(|r| r.outcome).collect::<Vec<_>>());
    let took = started.elapsed();
    assert!(
        matches!(sent.as_deref(), Ok([UploadOutcome::Confirmed])),
        "publication read another file's versions: {sent:?}"
    );
    sql(&v, &format!("UPDATE nodes SET size = 3 WHERE {others}"));

    println!("publication with 50,000 versions: {took:?}");
    assert!(took < Duration::from_secs(5), "{took:?}");
    let started = Instant::now();
    v.expire_versions(now_ms()).unwrap();
    println!(
        "periodic pass over 50,000 versions: {:?}",
        started.elapsed()
    );
    let file = v.stat("/f/file0.txt").unwrap().id;
    assert_eq!(v.versions(file).unwrap().len(), 2);
}

/// A release after this one may add a setting: publishing must go on.
#[tokio::test]
async fn settings_a_newer_release_saved_do_not_stop_uploads() {
    let (_fx, v) = setup().await;
    sql(
        &v,
        "UPDATE meta_text SET value = value || ' 1' WHERE key = 'versions'",
    );

    save(&v, b"two").await;

    let file = v.stat("/f").unwrap().id;
    assert_eq!(v.versions(file).unwrap().len(), 1);
}

/// A copy that reuses a part and never finishes must not let that part go while a catalog backup
/// still needs it. Older than versions; found while reviewing them.
#[tokio::test]
async fn a_part_an_unfinished_copy_shares_is_kept_for_the_backup() {
    let fx = Fx {
        dir: tempfile::tempdir().unwrap(),
        storage: Arc::new(MemoryStorage::new()),
    };
    let v = fx.open();
    let first: Vec<u8> = (0..1024u32).map(|i| (i % 251) as u8).collect();
    save(&v, &first).await;
    let backup = Fx {
        dir: tempfile::tempdir().unwrap(),
        storage: fx.storage.clone(),
    };
    std::fs::create_dir(backup.dir.path().join("vol")).unwrap();
    let taken = v
        .export_catalog(&backup.dir.path().join("vol/catalog.db"))
        .unwrap();
    v.set_snapshot_floor(Some(taken)).unwrap();

    // two copies: the first part of each is the one on the drive, the second fails
    for copy in ["/g", "/h"] {
        let h = v.create(copy).unwrap();
        v.write(h, 0, &first).await.unwrap();
        v.write(h, 1024, &[7; 100]).await.unwrap();
        v.close(h).unwrap();
    }
    fx.storage
        .fail_always(Op::Put, crate::storage::Fault::Permanent);
    v.run_uploads(1).await.unwrap();
    fx.storage.clear_faults();
    let staged = "SELECT CAST(COUNT(*) AS TEXT) FROM parts WHERE state = 'staged'";
    assert_eq!(text(&v, staged), "2", "each copy waits for its other part");

    save(&v, b"new").await;
    // one copy thrown away leaves a row older than the backup, which makes the shared part be
    // looked at while the other copy still waits
    v.delete("/h").unwrap();
    while v.process_deletions(100).await.unwrap() > 0 {}
    v.delete("/g").unwrap();
    while v.process_deletions(100).await.unwrap() > 0 {}

    assert_eq!(
        fx.storage.calls(Op::Delete),
        0,
        "the part the backup needs was deleted"
    );
    let old = backup.open();
    let file = old.stat("/f").unwrap().id;
    assert_eq!(bytes(&old, file).await, first);
}
