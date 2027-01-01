//! Setting a new password without the old one: with a recovery key, with this phone, or with
//! both, over the Telegram storage with the fake transport.

use std::sync::Arc;
use telefs_android_bridge::drives::{Device, DriveRecord, Recovery, Registry, SyncState};
use telefs_android_bridge::error::{BridgeError, ErrorCode};
use telefs_android_bridge::runtime::Cancellation;
use telefs_core::catalog::ROOT_ID;
use telefs_core::crypto::recovery::{PhoneSecret, RecoveryKey, needs_phone, seal};
use telefs_core::crypto::{MemoryKeyStore, unlock_key};
use telefs_telegram::error::TgError;
use telefs_telegram::secrets::{MemorySecretStore, SecretError, SecretStore};
use telefs_telegram::snapshot::{Head, SnapshotStore};
use telefs_telegram::storage::{StorageConfig, TelegramStorage};
use telefs_telegram::testing::FakeTransport;
use telefs_telegram::transport::{ChannelRef, Transport};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

#[path = "recovery/nopass.rs"]
mod nopass;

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

    /// The recovery envelope of every head the channel still has, old ones included.
    async fn envelopes(&self) -> Vec<Option<Vec<u8>>> {
        let pinned = self.fake.pinned_messages(self.channel()).await.unwrap();
        pinned
            .iter()
            .filter_map(|message| message.text.strip_prefix(HEAD))
            .map(|json| {
                let head: serde_json::Value = serde_json::from_str(json).unwrap();
                head.get("recovery")
                    .map(|it| serde_json::from_value(it.clone()).unwrap())
            })
            .collect()
    }

    /// What a release from before recovery posts: a head that knows nothing of the field.
    async fn publish_as_an_older_release(&self) -> i32 {
        let (id, mut head) = self.head().await;
        head.seq += 1;
        head.prev = Some((id, head.snapshot.clone()));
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
    assert!(phone.envelopes().await.iter().all(Option::is_none));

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
    for envelope in phone.envelopes().await.into_iter().flatten() {
        assert!(needs_phone(&envelope).unwrap(), "one method still opens it");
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

/// The paper of the replaced key may be the one that was lost: this phone's copy must not honour
/// it.
#[tokio::test]
async fn a_key_replaced_on_another_device_no_longer_opens_here() {
    let phone = Phone::new();
    let first = phone.new_key(FIRST).unwrap();
    let master = unlock_key(&phone.keys, FIRST).unwrap();
    let second = RecoveryKey::new().unwrap();
    let envelope = seal(&master, &second, None, phone.record.channel_id).unwrap();
    // Another device publishes the drive now, with another key.
    SnapshotStore::new(phone.storage(), Some(master))
        .with_recovery(Some(envelope))
        .publish(b"anything", 1)
        .await
        .unwrap();

    assert_eq!(
        code(phone.recover(Some(&first), SECOND)),
        ErrorCode::BadPassword
    );
    unlock_key(&phone.keys, FIRST).unwrap();
    phone.recover(Some(&second.text()), SECOND).unwrap();
    unlock_key(&phone.keys, SECOND).unwrap();
}

#[tokio::test]
async fn a_key_removed_on_another_device_no_longer_opens_here() {
    let phone = Phone::new();
    let key = phone.new_key(FIRST).unwrap();
    // A head of somebody else's without the field.
    phone.publish_as_an_older_release().await;

    assert_eq!(code(phone.recover(Some(&key), SECOND)), ErrorCode::NotFound);
    unlock_key(&phone.keys, FIRST).unwrap();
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
    assert!(phone.envelopes().await.iter().all(Option::is_none));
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

/// Blocks until the fake has the call it was told to pause.
fn until(reached: &Notify) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    runtime.block_on(reached.notified());
}

/// A secret store that still reads and removes, but no longer writes.
struct FullSecretStore<'a>(&'a MemorySecretStore);

impl SecretStore for FullSecretStore<'_> {
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, SecretError> {
        self.0.get(key)
    }

    fn put(&self, _: &str, _: &[u8]) -> Result<(), SecretError> {
        Err(SecretError::Io("full".into()))
    }

    fn remove(&self, key: &str) -> Result<(), SecretError> {
        self.0.remove(key)
    }
}

#[test]
fn a_set_up_cancelled_after_the_channel_has_it_is_undone_by_the_next_sync() {
    let phone = Phone::new();
    let id = &phone.record.id;
    let cut = Cancellation::new();
    // The head before last is being deleted: the new one is pinned, and not yet noted here.
    let (reached, _release) = phone.fake.pause_next_call("delete_messages");
    std::thread::scope(|scope| {
        let set_up = scope.spawn(|| {
            phone
                .drives
                .new_recovery_key(id, &phone.keys, &phone.secrets, FIRST, &cut)
        });
        until(&reached);
        cut.cancel();
        assert_eq!(code(set_up.join().unwrap()), ErrorCode::Cancelled);
    });

    phone.drives.sync(id, &phone.cancel).unwrap();
    // The key was never shown, so it does not stay on.
    assert_eq!(phone.status(), on(false, false, false));
    // And the head is still this phone's to replace.
    phone
        .drives
        .change_password(id, &phone.keys, FIRST, SECOND, &phone.cancel)
        .unwrap();
    assert_eq!(phone.opens_elsewhere(SECOND), Ok(()));
}

#[test]
fn a_sync_during_a_set_up_does_not_put_the_old_envelope_back() {
    let phone = Phone::new();
    let id = &phone.record.id;
    let (retiring, retire) = phone.fake.pause_next_call("delete_messages");
    let key = std::thread::scope(|scope| {
        let set_up = scope.spawn(|| phone.new_key(FIRST));
        until(&retiring);
        // Next come the look at what was just posted, and the check that it is what was sent.
        let (posted, go_on) = phone.fake.pause_next_call("pinned_messages");
        retire.notify_one();
        until(&posted);
        let (checking, check) = phone.fake.pause_next_call("pinned_messages");
        go_on.notify_one();
        until(&checking);
        // The app syncs on its own meanwhile.
        phone.drives.sync(id, &Cancellation::new()).unwrap();
        check.notify_one();
        set_up.join().unwrap().unwrap()
    });

    assert_eq!(phone.status(), on(true, false, false));
    assert!(phone.recover(Some(&key), SECOND).unwrap());
}

#[test]
fn a_new_key_is_returned_although_the_phone_cannot_be_trusted_again() {
    let phone = Phone::new();
    phone.require_both(FIRST, true).unwrap();
    let full = FullSecretStore(&phone.secrets);
    // The channel already has the new key and the old pair is over: losing it here would
    // leave recovery on with nothing that opens it.
    let key = phone
        .drives
        .require_both(
            &phone.record.id,
            &phone.keys,
            &full,
            FIRST,
            false,
            &phone.cancel,
        )
        .unwrap()
        .unwrap();

    assert_eq!(phone.status(), on(true, false, false));
    let empty = MemorySecretStore::new();
    assert!(phone.recover_with(&empty, Some(&key), SECOND).unwrap());
}

#[test]
fn a_damaged_phone_entry_does_not_hide_the_recovery_key() {
    let phone = Phone::new();
    let key = phone.new_key(FIRST).unwrap();
    let entry = format!("recovery:{}", phone.record.id);
    phone.secrets.put(&entry, b"damaged").unwrap();

    // The app offers "forgot password" by this answer.
    assert_eq!(phone.status(), on(true, false, false));
    let second = phone.new_key(FIRST).unwrap();
    assert_ne!(key, second);
    assert!(phone.recover(Some(&second), SECOND).unwrap());
}

#[tokio::test]
async fn the_phone_keeps_its_half_while_the_envelope_kept_here_needs_it() {
    let phone = Phone::new();
    let key = phone.require_both(FIRST, true).unwrap().unwrap();
    // An older release of this phone dropped the field; it is put back by the next sync.
    let older = phone.publish_as_an_older_release().await;
    let published = phone
        .dir
        .path()
        .join("a/drives")
        .join(&phone.record.id)
        .join("published");
    std::fs::write(published, older.to_string()).unwrap();
    assert_eq!(code(phone.trust(FIRST, false)), ErrorCode::WrongState);

    phone.drives.sync(&phone.record.id, &phone.cancel).unwrap();
    assert_eq!(phone.status(), on(true, true, true));
    assert!(phone.recover(Some(&key), SECOND).unwrap());
}

#[test]
fn the_phone_knows_it_holds_half_with_the_channel_out_of_reach() {
    let phone = Phone::new();
    let holds = || {
        phone
            .drives
            .holds_half(&phone.record.id, &phone.secrets)
            .unwrap()
    };
    assert!(!holds());
    phone.trust(FIRST, true).unwrap();
    assert!(!holds(), "the master key alone is not a half");
    phone.require_both(FIRST, true).unwrap();
    phone
        .fake
        .fail_next("pinned_messages", 1000, TgError::Io("offline".into()));
    assert!(holds());
}
