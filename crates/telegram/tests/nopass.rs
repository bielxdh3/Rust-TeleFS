//! The head of a drive whose password was removed, and when a device believes the key it carries.

use std::path::PathBuf;
use std::sync::Arc;
use telefs_core::crypto::recovery::{RecoveryKey, seal};
use telefs_core::crypto::{KdfParams, KeyStore, MasterKey, MemoryKeyStore, create_key, unlock_key};
use telefs_core::volume::{UploadOutcome, Volume, VolumeConfig};
use telefs_telegram::open_key::believes;
use telefs_telegram::snapshot::{Head, SnapshotStore, catalog_bytes};
use telefs_telegram::storage::{StorageConfig, TelegramStorage};
use telefs_telegram::testing::FakeTransport;
use telefs_telegram::transport::{ChannelRef, Transport};
use tokio_util::sync::CancellationToken;

const HEAD: &str = "telefs:1 head ";
const PASSWORD: &str = "the old password";

fn cheap() -> KdfParams {
    KdfParams {
        memory_kib: 8,
        iterations: 1,
        parallelism: 1,
    }
}

fn new_key() -> (MemoryKeyStore, MasterKey) {
    let store = MemoryKeyStore::new();
    let key = create_key(&store, PASSWORD, cheap()).unwrap();
    (store, key)
}

/// A drive with a password, one file and a published list with a hint and a recovery key.
struct Drive {
    dir: tempfile::TempDir,
    fake: Arc<FakeTransport>,
    channel: ChannelRef,
    storage: TelegramStorage<FakeTransport>,
    keys: MemoryKeyStore,
    key: MasterKey,
    list: Vec<u8>,
}

impl Drive {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let fake = Arc::new(FakeTransport::new());
        let channel = fake.seed_channel("vol", "telefs-volume:1:abc").channel;
        let storage = TelegramStorage::new(
            fake.clone(),
            channel,
            StorageConfig::default(),
            CancellationToken::new(),
        );
        let (keys, key) = new_key();
        let root = dir.path().join("pc");
        let vol = Volume::open_encrypted(
            &root,
            Arc::new(storage.clone()),
            VolumeConfig::default(),
            &key,
        )
        .unwrap();
        let h = vol.create("/a.txt").unwrap();
        vol.write(h, 0, b"sealed content").await.unwrap();
        vol.close(h).unwrap();
        for report in vol.run_uploads(1).await.unwrap() {
            assert_eq!(report.outcome, UploadOutcome::Confirmed);
        }
        let list = catalog_bytes(&vol, dir.path()).unwrap().0;
        let drive = Self {
            dir,
            fake,
            channel,
            storage,
            keys,
            key,
            list,
        };
        let recovery = seal(&drive.key, &RecoveryKey::new().unwrap(), None, channel.id);
        drive
            .publisher(&drive.key)
            .with_password_hint(Some("usual".into()))
            .with_recovery(Some(recovery.unwrap()))
            .publish(&drive.list, 1)
            .await
            .unwrap();
        drive
    }

    fn publisher(&self, key: &MasterKey) -> SnapshotStore<FakeTransport> {
        SnapshotStore::new(self.storage.clone(), Some(key.clone()))
            .with_key_envelope(self.keys.load().unwrap())
    }

    async fn remove_password(&self) {
        self.publisher(&self.key)
            .with_password_removed(true)
            .publish(&self.list, 2)
            .await
            .unwrap();
    }

    /// The newest head, as its message has it.
    async fn posted(&self) -> serde_json::Value {
        let pinned = self.fake.pinned_messages(self.channel).await.unwrap();
        let text = pinned[0].text.strip_prefix(HEAD).unwrap();
        serde_json::from_str(text).unwrap()
    }

    async fn head(&self) -> (Head, Option<MasterKey>) {
        let store = SnapshotStore::new(self.storage.clone(), None);
        let (_, head) = store.latest().await.unwrap().unwrap();
        (head, store.open_key_seen())
    }

    async fn believed(&self, known: Option<&MasterKey>, root: PathBuf) -> bool {
        let (head, open) = self.head().await;
        match open {
            Some(open) => believes(&self.storage, &head, &open, known, &root)
                .await
                .unwrap(),
            None => false,
        }
    }

    fn root(&self) -> PathBuf {
        self.dir.path().join("pc")
    }
}

#[tokio::test]
async fn the_head_carries_the_key_and_loses_what_belonged_to_the_password() {
    let drive = Drive::new().await;
    assert!(drive.posted().await.get("open_key").is_none());

    drive.remove_password().await;
    let head = drive.posted().await;
    assert!(head.get("open_key").is_some(), "{head}");
    assert!(head.get("recovery").is_none(), "{head}");
    assert!(head.get("password_hint").is_none(), "{head}");
    assert!(head["key_envelope"].is_array(), "{head}");
    assert_eq!(head["encrypted"], true);
    assert!(drive.head().await.1 == Some(drive.key.clone()));

    // A device that has not heard of it publishes with the same key: the field stays, and
    // what it still keeps of the password does not come back.
    drive
        .publisher(&drive.key)
        .with_password_hint(Some("usual".into()))
        .with_recovery(Some(vec![1; 74]))
        .publish(&drive.list, 3)
        .await
        .unwrap();
    let head = drive.posted().await;
    assert!(head.get("open_key").is_some(), "{head}");
    assert!(head.get("recovery").is_none(), "{head}");
    assert!(head.get("password_hint").is_none(), "{head}");

    // One without the password's envelope keeps the one that is there.
    SnapshotStore::new(drive.storage.clone(), Some(drive.key.clone()))
        .with_password_removed(true)
        .publish(&drive.list, 4)
        .await
        .unwrap();
    assert!(drive.posted().await["key_envelope"].is_array());
}

#[tokio::test]
async fn a_release_that_knows_nothing_of_the_field_opens_with_the_old_password() {
    let drive = Drive::new().await;
    drive.remove_password().await;
    // `Head` is what such a release reads: the field is not in it.
    let head: Head = serde_json::from_value(drive.posted().await).unwrap();
    assert!(head.encrypted);
    let keys = MemoryKeyStore::new();
    keys.save(&head.key_envelope.unwrap()).unwrap();
    let key = unlock_key(&keys, PASSWORD).unwrap();
    let old = SnapshotStore::new(drive.storage.clone(), Some(key));
    assert!(!old.restore().await.unwrap().is_empty());
}

#[tokio::test]
async fn the_key_is_believed_only_when_it_is_the_drives() {
    let drive = Drive::new().await;
    drive.remove_password().await;
    let never = drive.dir.path().join("never");
    assert!(drive.believed(None, never.clone()).await);
    assert!(drive.believed(None, drive.root()).await);
    assert!(drive.believed(Some(&drive.key), drive.root()).await);
    let other = new_key().1;
    assert!(!drive.believed(Some(&other), drive.root()).await);

    // Another key beside the drive's own list: it opens nothing.
    let mut forged = drive.posted().await;
    forged["open_key"] = serde_json::to_value(other.to_clear()).unwrap();
    let (id, head) = SnapshotStore::new(drive.storage.clone(), None)
        .latest()
        .await
        .unwrap()
        .unwrap();
    forged["seq"] = (head.seq + 1).into();
    forged["prev"] = serde_json::to_value((id, head.snapshot)).unwrap();
    let text = format!("{HEAD}{forged}");
    let message = drive.fake.send_text(drive.channel, &text).await.unwrap();
    drive
        .fake
        .pin_message(drive.channel, message.id)
        .await
        .unwrap();
    assert!(drive.head().await.1 == Some(other.clone()));
    assert!(!drive.believed(None, never).await);
    assert!(!drive.believed(None, drive.root()).await);

    // A list of the attacker's own, sealed with their key: the files here are not.
    SnapshotStore::new(drive.storage.clone(), Some(other))
        .with_password_removed(true)
        .publish(&drive.list, 5)
        .await
        .unwrap();
    assert!(!drive.believed(None, drive.root()).await);
    assert!(!drive.believed(Some(&drive.key), drive.root()).await);
}
