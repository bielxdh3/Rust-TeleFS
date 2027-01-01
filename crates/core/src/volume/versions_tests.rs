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
