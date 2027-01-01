//! Setting a new password without the old one: with a recovery key, with this phone, or with
//! both, over the Telegram storage with the fake transport.

use std::sync::Arc;
use telefs_android_bridge::drives::{Device, DriveRecord, Recovery, Registry, SyncState};
use telefs_android_bridge::error::{BridgeError, ErrorCode};
use telefs_android_bridge::runtime::Cancellation;
use telefs_core::catalog::ROOT_ID;
use telefs_core::crypto::recovery::{PhoneSecret, RecoveryKey, needs_phone};
use telefs_core::crypto::{MemoryKeyStore, unlock_key};
use telefs_telegram::error::TgError;
use telefs_telegram::secrets::{MemorySecretStore, SecretStore};
use telefs_telegram::snapshot::{Head, SnapshotStore};
use telefs_telegram::storage::{StorageConfig, TelegramStorage};
use telefs_telegram::testing::FakeTransport;
use telefs_telegram::transport::{ChannelRef, Transport};
use tokio_util::sync::CancellationToken;

const HEAD: &str = "telefs:1 head ";
const FIRST: &str = "first-password";
const SECOND: &str = "second-password";

fn registry(dir: &std::path::Path, fake: &Arc<FakeTransport>) -> Registry<FakeTransport> {
    let device = Device {
        total_memory_bytes: 2 << 30,
        free_storage_bytes: 16 << 30,
        boot_count: Some(1),
    };
    Registry::new(dir, fake.clone(), device)
}

fn code<T>(result: Result<T, BridgeError>) -> ErrorCode {
    match result {
        Ok(_) => panic!("expected an error"),
        Err(error) => error.code,
    }
}

fn on(key: bool, this_phone: bool, both: bool) -> Recovery {
    Recovery {
        key,
        this_phone,
        both,
    }
}

/// A phone with an encrypted drive of its own, and what it keeps for it.
struct Phone {
    dir: tempfile::TempDir,
    fake: Arc<FakeTransport>,
    drives: Registry<FakeTransport>,
    record: DriveRecord,
    keys: MemoryKeyStore,
    secrets: MemorySecretStore,
    cancel: Cancellation,
}

impl Phone {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let fake = Arc::new(FakeTransport::new());
        let drives = registry(&dir.path().join("a"), &fake);
        let cancel = Cancellation::new();
        let record = drives.create("Secret", &cancel).unwrap();
        let keys = MemoryKeyStore::new();
        drives
            .enable_encryption(&record.id, &keys, FIRST, &cancel)
            .unwrap();
        Self {
            dir,
            fake,
            drives,
            record,
            keys,
            secrets: MemorySecretStore::new(),
            cancel,
        }
    }

    fn status(&self) -> Recovery {
        self.drives
            .recovery(&self.record.id, &self.secrets, &self.cancel)
            .unwrap()
    }

    fn new_key(&self, password: &str) -> Result<String, BridgeError> {
        self.drives
            .new_recovery_key(
                &self.record.id,
                &self.keys,
                &self.secrets,
                password,
                &self.cancel,
            )
            .map(|key| key.to_string())
    }

    fn trust(&self, password: &str, on: bool) -> Result<(), BridgeError> {
        self.drives.trust_this_phone(
            &self.record.id,
            &self.keys,
            &self.secrets,
            password,
            on,
            &self.cancel,
        )
    }

    fn require_both(&self, password: &str, on: bool) -> Result<Option<String>, BridgeError> {
        self.drives
            .require_both(
                &self.record.id,
                &self.keys,
                &self.secrets,
                password,
                on,
                &self.cancel,
            )
            .map(|key| key.map(|key| key.to_string()))
    }

    fn remove_key(&self, password: &str) -> Result<(), BridgeError> {
        self.drives
            .remove_recovery_key(&self.record.id, &self.keys, password, &self.cancel)
    }

    fn recover(&self, key: Option<&str>, password: &str) -> Result<bool, BridgeError> {
        self.recover_with(&self.secrets, key, password)
    }

    fn recover_with(
        &self,
        secrets: &dyn SecretStore,
        key: Option<&str>,
        password: &str,
    ) -> Result<bool, BridgeError> {
        self.drives.recover(
            &self.record.id,
            &self.keys,
            secrets,
            key,
            password,
            &self.cancel,
        )
    }

    /// Whether a freshly installed phone opens the drive with `password`.
    fn opens_elsewhere(&self, password: &str) -> Result<(), ErrorCode> {
        let dir = tempfile::tempdir().unwrap();
        let other = registry(dir.path(), &self.fake);
        other.adopt(self.record.channel_id, &self.cancel).unwrap();
        let keys = MemoryKeyStore::new();
        other
            .open(&self.record.id, Some((&keys, password)), &self.cancel)
            .map(|_| ())
            .map_err(|error| error.code)
    }

    fn channel(&self) -> ChannelRef {
        ChannelRef {
            id: self.record.channel_id,
            access_hash: self.record.access_hash,
        }
    }

    fn storage(&self) -> TelegramStorage<FakeTransport> {
        TelegramStorage::new(
            self.fake.clone(),
            self.channel(),
            StorageConfig::default(),
            CancellationToken::new(),
        )
    }

    async fn head(&self) -> (i32, Head) {
        SnapshotStore::new(self.storage(), None)
            .latest()
            .await
            .unwrap()
            .unwrap()
    }

    /// Every head the channel still has, old ones included.
    async fn heads(&self) -> Vec<Head> {
        let pinned = self.fake.pinned_messages(self.channel()).await.unwrap();
        pinned
            .iter()
            .filter_map(|message| message.text.strip_prefix(HEAD))
            .map(|json| serde_json::from_str(json).unwrap())
            .collect()
    }

    /// What a release from before recovery posts: the same head without the field.
    async fn publish_as_an_older_release(&self) -> i32 {
        let (id, mut head) = self.head().await;
        head.seq += 1;
        head.prev = Some((id, head.snapshot.clone()));
        head.recovery = None;
        let text = format!("{HEAD}{}", serde_json::to_string(&head).unwrap());
        let message = self.fake.send_text(self.channel(), &text).await.unwrap();
        self.fake
            .pin_message(self.channel(), message.id)
            .await
            .unwrap();
        message.id
    }

    fn fail_the_next_upload(&self) {
        let refused = TgError::rpc(400, "MEDIA_INVALID", None);
        self.fake.fail_next("send_document", 1, refused);
    }
}

fn another_key() -> String {
    RecoveryKey::new().unwrap().text().to_string()
}

#[test]
fn a_recovery_key_sets_a_new_password_without_the_old_one() {
    let phone = Phone::new();
    assert_eq!(phone.status(), on(false, false, false));
    assert_eq!(code(phone.new_key("not-it-at-all")), ErrorCode::BadPassword);
    let key = phone.new_key(FIRST).unwrap();
    assert_eq!(phone.status(), on(true, false, false));

    let wrong = phone.recover(Some(&another_key()), SECOND);
    assert_eq!(code(wrong), ErrorCode::BadPassword);
    let typo = phone.recover(Some("not a key"), SECOND);
    assert_eq!(code(typo), ErrorCode::InvalidName);
    let short = phone.recover(Some(&key), "short");
    assert_eq!(code(short), ErrorCode::BadPassword);

    assert!(phone.recover(Some(&key), SECOND).unwrap());
    assert_eq!(phone.opens_elsewhere(FIRST), Err(ErrorCode::BadPassword));
    assert_eq!(phone.opens_elsewhere(SECOND), Ok(()));
    assert_eq!(phone.status(), on(true, false, false));
}

#[tokio::test]
async fn a_new_phone_recovers_with_the_key_and_reads_the_files_as_they_are() {
    let phone = Phone::new();
    let drive = phone
        .drives
        .open(&phone.record.id, None, &phone.cancel)
        .unwrap();
    let file = drive.create_file(ROOT_ID, "a").unwrap();
    file.write_at(0, b"kept".to_vec(), &Cancellation::new())
        .await
        .unwrap();
    file.close().unwrap();
    drive
        .run_uploads(|| true, &Cancellation::new())
        .await
        .unwrap();
    assert_eq!(
        phone.drives.sync(&phone.record.id, &phone.cancel).unwrap(),
        SyncState::UpToDate
    );
    let key = phone.new_key(FIRST).unwrap();

    let new = registry(&phone.dir.path().join("b"), &phone.fake);
    new.adopt(phone.record.channel_id, &phone.cancel).unwrap();
    let (keys, secrets) = (MemoryKeyStore::new(), MemorySecretStore::new());
    let id = &phone.record.id;
    let published = new
        .recover(id, &keys, &secrets, Some(&key), SECOND, &phone.cancel)
        .unwrap();
    // The old phone is the one that publishes this drive: its head is left alone.
    assert!(!published);
    let drive = new.open(id, Some((&keys, SECOND)), &phone.cancel).unwrap();
    let a = drive.list_children(ROOT_ID, 0, 10).unwrap().remove(0);
    let open = drive.open(a.id).unwrap();
    let read = open.read_at(0, 100, &Cancellation::new()).await.unwrap();
    assert_eq!(read, b"kept");
    open.close().unwrap();

    assert_eq!(
        new.recovery(id, &secrets, &phone.cancel).unwrap(),
        on(true, false, false)
    );
    let set_up = new.new_recovery_key(id, &keys, &secrets, SECOND, &phone.cancel);
    assert_eq!(code(set_up), ErrorCode::ReadOnly);
}

#[tokio::test]
async fn this_phone_alone_sets_a_new_password_and_publishes_nothing_of_it() {
    let phone = Phone::new();
    assert_eq!(
        code(phone.trust("not-it-at-all", true)),
        ErrorCode::BadPassword
    );
    phone.trust(FIRST, true).unwrap();
    assert_eq!(phone.status(), on(false, true, false));
    assert_eq!(phone.head().await.1.recovery, None);

    let elsewhere = phone.recover_with(&MemorySecretStore::new(), None, SECOND);
    assert_eq!(code(elsewhere), ErrorCode::KeyUnavailable);
    let no_key = phone.recover(Some(&another_key()), SECOND);
    assert_eq!(code(no_key), ErrorCode::NotFound);

    assert!(phone.recover(None, SECOND).unwrap());
    assert_eq!(phone.opens_elsewhere(SECOND), Ok(()));

    phone.trust(SECOND, false).unwrap();
    assert_eq!(phone.status(), on(false, false, false));
    assert_eq!(code(phone.recover(None, FIRST)), ErrorCode::KeyUnavailable);
}

#[tokio::test]
async fn with_both_required_neither_alone_is_enough() {
    let phone = Phone::new();
    let first = phone.new_key(FIRST).unwrap();
    phone.trust(FIRST, true).unwrap();

    let second = phone.require_both(FIRST, true).unwrap().unwrap();
    assert_ne!(first, second);
    assert_eq!(phone.status(), on(true, true, true));
    assert_eq!(phone.require_both(FIRST, true).unwrap(), None);
    // The phone no longer keeps the master key, and no head left has an envelope of one method.
    let master = unlock_key(&phone.keys, FIRST).unwrap();
    let kept = phone
        .secrets
        .get(&format!("recovery:{}", phone.record.id))
        .unwrap()
        .unwrap();
    assert_ne!(kept, *PhoneSecret::Master(master).to_bytes());
    for head in phone.heads().await {
        let single = head.recovery.is_some_and(|it| !needs_phone(&it).unwrap());
        assert!(!single, "head {} still opens with one method", head.seq);
    }

    let phone_alone = phone.recover(None, SECOND);
    assert_eq!(code(phone_alone), ErrorCode::KeyUnavailable);
    let key_alone = phone.recover_with(&MemorySecretStore::new(), Some(&second), SECOND);
    assert_eq!(code(key_alone), ErrorCode::KeyUnavailable);
    let old_key = phone.recover(Some(&first), SECOND);
    assert_eq!(code(old_key), ErrorCode::BadPassword);
    assert_eq!(code(phone.trust(FIRST, false)), ErrorCode::WrongState);
    assert_eq!(code(phone.remove_key(FIRST)), ErrorCode::WrongState);

    // A replaced key still needs the phone, and the one before it is over.
    let third = phone.new_key(FIRST).unwrap();
    assert_eq!(phone.status(), on(true, true, true));
    let replaced = phone.recover(Some(&second), SECOND);
    assert_eq!(code(replaced), ErrorCode::BadPassword);
    assert!(phone.recover(Some(&third), SECOND).unwrap());

    // Without the requirement each is enough again, with a new key.
    let fourth = phone.require_both(SECOND, false).unwrap().unwrap();
    assert_eq!(phone.status(), on(true, true, false));
    let empty = MemorySecretStore::new();
    assert!(
        phone
            .recover_with(&empty, Some(&fourth), "third-password")
            .unwrap()
    );
    assert!(phone.recover(None, "fourth-password").unwrap());
    assert_eq!(phone.require_both("fourth-password", false).unwrap(), None);
}

#[test]
fn changing_the_password_keeps_recovery() {
    let phone = Phone::new();
    let key = phone.new_key(FIRST).unwrap();
    phone.trust(FIRST, true).unwrap();
    phone
        .drives
        .change_password(&phone.record.id, &phone.keys, FIRST, SECOND, &phone.cancel)
        .unwrap();

    assert_eq!(phone.status(), on(true, true, false));
    assert!(phone.recover(Some(&key), "third-password").unwrap());
    assert!(phone.recover(None, "fourth-password").unwrap());
    assert_eq!(phone.opens_elsewhere("fourth-password"), Ok(()));
}

#[tokio::test]
async fn an_older_release_that_drops_the_field_is_seen_and_undone() {
    let phone = Phone::new();
    let key = phone.new_key(FIRST).unwrap();

    let older = phone.publish_as_an_older_release().await;
    assert_eq!(phone.status(), on(false, false, false));
    // Somebody else's head is reported as it is, and never replaced.
    phone.drives.sync(&phone.record.id, &phone.cancel).unwrap();
    assert_eq!(phone.head().await.0, older);
    assert_eq!(phone.status(), on(false, false, false));

    // The older release was this phone's: the head is its own, and gets the field back.
    let published = phone
        .dir
        .path()
        .join("a/drives")
        .join(&phone.record.id)
        .join("published");
    std::fs::write(published, older.to_string()).unwrap();
    assert_eq!(
        phone.drives.sync(&phone.record.id, &phone.cancel).unwrap(),
        SyncState::UpToDate
    );
    assert_eq!(phone.status(), on(true, false, false));
    assert!(phone.recover(Some(&key), SECOND).unwrap());
}

#[test]
fn a_set_up_that_does_not_reach_the_channel_leaves_nothing_on() {
    let phone = Phone::new();
    phone.fail_the_next_upload();
    assert!(phone.new_key(FIRST).is_err());
    assert_eq!(phone.status(), on(false, false, false));
    phone.drives.sync(&phone.record.id, &phone.cancel).unwrap();
    assert_eq!(phone.status(), on(false, false, false));

    phone.trust(FIRST, true).unwrap();
    phone.fail_the_next_upload();
    assert!(phone.require_both(FIRST, true).is_err());
    assert_eq!(phone.status(), on(false, true, false));
    assert!(phone.recover(None, SECOND).unwrap());
}

#[test]
fn a_new_password_that_did_not_reach_the_channel_goes_with_the_next_sync() {
    let phone = Phone::new();
    let key = phone.new_key(FIRST).unwrap();
    phone.fail_the_next_upload();

    assert!(!phone.recover(Some(&key), SECOND).unwrap());
    unlock_key(&phone.keys, SECOND).unwrap();
    assert_eq!(phone.opens_elsewhere(FIRST), Ok(()));
    phone.drives.sync(&phone.record.id, &phone.cancel).unwrap();
    assert_eq!(phone.opens_elsewhere(SECOND), Ok(()));
}

#[tokio::test]
async fn removing_the_recovery_key_takes_it_out_of_the_channel() {
    let phone = Phone::new();
    let key = phone.new_key(FIRST).unwrap();
    assert_eq!(
        code(phone.remove_key("not-it-at-all")),
        ErrorCode::BadPassword
    );
    phone.remove_key(FIRST).unwrap();

    assert_eq!(phone.status(), on(false, false, false));
    for head in phone.heads().await {
        assert_eq!(head.recovery, None, "head {} still has it", head.seq);
    }
    let gone = phone.recover(Some(&key), SECOND);
    assert_eq!(code(gone), ErrorCode::NotFound);
}

#[tokio::test]
async fn a_damaged_envelope_is_refused_and_not_reported_as_on() {
    let phone = Phone::new();
    let master = unlock_key(&phone.keys, FIRST).unwrap();
    SnapshotStore::new(phone.storage(), Some(master))
        .with_recovery(Some(vec![9; 10]))
        .publish(b"anything", 1)
        .await
        .unwrap();

    assert_eq!(phone.status(), on(false, false, false));
    let damaged = phone.recover(Some(&another_key()), SECOND);
    assert_eq!(code(damaged), ErrorCode::Integrity);
    unlock_key(&phone.keys, FIRST).unwrap();
}

#[test]
fn a_drive_without_a_password_has_nothing_to_recover() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeTransport::new());
    let drives = registry(dir.path(), &fake);
    let cancel = Cancellation::new();
    let record = drives.create("Open", &cancel).unwrap();
    let (keys, secrets) = (MemoryKeyStore::new(), MemorySecretStore::new());
    let id = &record.id;

    assert_eq!(
        drives.recovery(id, &secrets, &cancel).unwrap(),
        on(false, false, false)
    );
    let set_up = drives.new_recovery_key(id, &keys, &secrets, FIRST, &cancel);
    assert_eq!(code(set_up), ErrorCode::WrongState);
    let recover = drives.recover(id, &keys, &secrets, None, SECOND, &cancel);
    assert_eq!(code(recover), ErrorCode::WrongState);
}
