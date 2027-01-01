//! Taking a drive off the phone, and deleting it from Telegram, over the fake transport.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use telefs_android_bridge::drives::{Device, DriveRecord, Registry, SyncState};
use telefs_android_bridge::error::{BridgeError, ErrorCode};
use telefs_android_bridge::runtime::Cancellation;
use telefs_core::catalog::ROOT_ID;
use telefs_telegram::error::TgError;
use telefs_telegram::snapshot::{RemoteRouting, SnapshotStore};
use telefs_telegram::storage::{StorageConfig, TelegramStorage};
use telefs_telegram::testing::FakeTransport;
use telefs_telegram::transport::{ChannelRef, ChannelRoute, Transport};
use tokio_util::sync::CancellationToken;

type Done = Result<(), BridgeError>;

const GIB: u64 = 1 << 30;

fn registry(dir: &Path, fake: &Arc<FakeTransport>) -> Registry<FakeTransport> {
    let device = Device {
        total_memory_bytes: 2 * GIB,
        free_storage_bytes: 16 * GIB,
        boot_count: Some(1),
    };
    Registry::new(dir, fake.clone(), device)
}

struct Phone {
    dir: tempfile::TempDir,
    fake: Arc<FakeTransport>,
    registry: Registry<FakeTransport>,
}

fn phone() -> Phone {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeTransport::new());
    let registry = registry(dir.path(), &fake);
    Phone {
        dir,
        fake,
        registry,
    }
}

impl Phone {
    fn make(&self, name: &str) -> DriveRecord {
        self.registry.create(name, &Cancellation::new()).unwrap()
    }

    fn folder(&self, drive: &DriveRecord) -> PathBuf {
        self.dir.path().join("drives").join(&drive.id)
    }

    fn channel_exists(&self, drive: &DriveRecord) -> bool {
        let found = self.registry.discover(&Cancellation::new()).unwrap();
        found.iter().any(|f| f.channel_id == drive.channel_id)
    }

    fn delete(&self, drive: &DriveRecord) -> Done {
        self.registry
            .delete_everywhere(&drive.id, &|| Ok(()), &Cancellation::new())
    }

    fn remove(&self, drive: &DriveRecord) -> Done {
        self.registry
            .remove_from_phone(&drive.id, &|| Ok(()), &Cancellation::new())
    }

    /// A file saved on the drive and not sent yet.
    async fn write(&self, drive: &DriveRecord, name: &str) {
        let open = self
            .registry
            .open(&drive.id, None, &Cancellation::new())
            .unwrap();
        let file = open.create_file(ROOT_ID, name).unwrap();
        file.write_at(0, vec![7; 600], &Cancellation::new())
            .await
            .unwrap();
        file.close().unwrap();
    }

    async fn upload(&self, drive: &DriveRecord) {
        let open = self
            .registry
            .open(&drive.id, None, &Cancellation::new())
            .unwrap();
        open.run_uploads(|| true, &Cancellation::new())
            .await
            .unwrap();
    }

    /// Nothing of the drive changed: it is listed, its folder is there and it opens.
    fn assert_kept(&self, drive: &DriveRecord) {
        assert!(self.registry.drives().unwrap().contains(drive));
        assert!(self.folder(drive).join("vol/catalog.db").exists());
    }

    fn assert_gone(&self, drive: &DriveRecord) {
        assert!(!self.registry.drives().unwrap().contains(drive));
        assert!(!self.folder(drive).exists(), "its folder was left");
        let opened = self
            .registry
            .open(&drive.id, None, &Cancellation::new())
            .map(|_| ());
        assert_eq!(opened.unwrap_err().code, ErrorCode::NotFound);
    }
}

fn refusals() -> [TgError; 5] {
    [
        TgError::Io("reset".into()),
        TgError::rpc(420, "FLOOD_WAIT", Some(30)),
        TgError::rpc(400, "CHAT_ADMIN_REQUIRED", None),
        TgError::rpc(401, "AUTH_KEY_UNREGISTERED", None),
        TgError::rpc(403, "CHAT_WRITE_FORBIDDEN", None),
    ]
}

#[test]
fn nothing_local_is_touched_when_telegram_refuses_or_is_out_of_reach() {
    let phone = phone();
    let drive = phone.make("Holidays");
    for error in refusals() {
        phone.fake.fail_next("delete_channel", 1, error.clone());
        let forgot = Cell::new(false);
        let refused = phone.registry.delete_everywhere(
            &drive.id,
            &|| {
                forgot.set(true);
                Ok(())
            },
            &Cancellation::new(),
        );
        assert_eq!(
            refused.unwrap_err().code,
            BridgeError::from(error.clone()).code,
            "{error}"
        );
        assert!(!forgot.get(), "{error}: the app's data was dropped");
        phone.assert_kept(&drive);
        assert!(phone.channel_exists(&drive));
    }
}

/// What a deleted channel answers, and one this account merely cannot reach.
const GONE_ANSWERS: [(i32, &str); 3] = [
    (406, "CHANNEL_PRIVATE"),
    (400, "CHANNEL_INVALID"),
    (400, "CHAT_FORBIDDEN"),
];

#[test]
fn a_private_or_invalid_answer_for_a_channel_still_there_deletes_nothing() {
    let phone = phone();
    let drive = phone.make("Holidays");
    for (code, name) in GONE_ANSWERS {
        phone
            .fake
            .fail_next("delete_channel", 1, TgError::rpc(code, name, None));
        assert_eq!(
            phone.delete(&drive).unwrap_err().code,
            ErrorCode::Telegram,
            "{name}"
        );
        phone.assert_kept(&drive);
    }
}

#[test]
fn a_channel_not_proven_gone_is_not_taken_as_deleted() {
    let phone = phone();
    let drive = phone.make("Holidays");
    phone.fake.fail_next(
        "delete_channel",
        1,
        TgError::rpc(406, "CHANNEL_PRIVATE", None),
    );
    phone
        .fake
        .fail_next("owned_channels", 1, TgError::Io("reset".into()));
    assert!(phone.delete(&drive).is_err());
    phone.assert_kept(&drive);
}

#[test]
fn deleting_takes_the_channel_the_record_and_the_folder() {
    let phone = phone();
    let drive = phone.make("Holidays");
    phone.delete(&drive).unwrap();
    assert!(!phone.channel_exists(&drive));
    phone.assert_gone(&drive);
}

#[test]
fn trying_again_finishes_a_delete_the_app_died_in() {
    let phone = phone();
    let drive = phone.make("Holidays");
    // The channel went, then the app died before the local half was done.
    let died = phone.registry.delete_everywhere(
        &drive.id,
        &|| Err(ErrorCode::Io.into()),
        &Cancellation::new(),
    );
    assert_eq!(died.unwrap_err().code, ErrorCode::Io);
    assert!(!phone.channel_exists(&drive));
    assert!(phone.registry.drives().unwrap().contains(&drive));

    // A new process, over the same phone.
    let again = registry(phone.dir.path(), &phone.fake);
    again
        .delete_everywhere(&drive.id, &|| Ok(()), &Cancellation::new())
        .unwrap();
    assert!(again.drives().unwrap().is_empty());
    assert!(!phone.folder(&drive).exists());
}

#[test]
fn a_channel_deleted_elsewhere_can_still_be_deleted_here() {
    for (code, name) in GONE_ANSWERS {
        let phone = phone();
        let drive = phone.make("Holidays");
        phone.delete(&drive).unwrap();
        phone.registry.add(drive.clone()).unwrap();
        phone
            .fake
            .fail_next("delete_channel", 1, TgError::rpc(code, name, None));
        phone.delete(&drive).unwrap();
        phone.assert_gone(&drive);
    }
}

#[tokio::test]
async fn deleting_one_drive_leaves_the_others_whole_and_in_order() {
    let phone = phone();
    let (first, middle, last) = (phone.make("One"), phone.make("Two"), phone.make("Three"));
    for drive in [&first, &middle, &last] {
        phone.write(drive, "a").await;
    }
    phone.delete(&middle).unwrap();

    assert_eq!(
        phone.registry.drives().unwrap(),
        [first.clone(), last.clone()]
    );
    phone.assert_gone(&middle);
    for drive in [&first, &last] {
        phone.assert_kept(drive);
        assert!(phone.channel_exists(drive));
        let open = phone
            .registry
            .open(&drive.id, None, &Cancellation::new())
            .unwrap();
        assert_eq!(open.list_children(ROOT_ID, 0, 10).unwrap().len(), 1);
    }
}

#[tokio::test]
async fn removing_from_the_phone_is_refused_while_a_file_was_not_sent() {
    let phone = phone();
    let drive = phone.make("Holidays");
    phone.write(&drive, "a").await;
    let forgot = Cell::new(false);
    let refused = phone.registry.remove_from_phone(
        &drive.id,
        &|| {
            forgot.set(true);
            Ok(())
        },
        &Cancellation::new(),
    );
    assert_eq!(refused.unwrap_err().code, ErrorCode::Unsent);
    assert!(!forgot.get());
    phone.assert_kept(&drive);

    phone.upload(&drive).await;
    phone.remove(&drive).unwrap();
    phone.assert_gone(&drive);
    assert!(phone.channel_exists(&drive), "Telegram was touched");
    assert_eq!(phone.fake.calls("delete_channel"), 0);
    // It can be added again, with what it had.
    phone
        .registry
        .adopt(drive.channel_id, &Cancellation::new())
        .unwrap();
    let open = phone
        .registry
        .open(&drive.id, None, &Cancellation::new())
        .unwrap();
    assert_eq!(open.list_children(ROOT_ID, 0, 10).unwrap().len(), 1);
}

#[test]
fn removing_from_the_phone_is_refused_while_the_file_list_is_not_on_telegram() {
    let phone = phone();
    let drive = phone.make("Holidays");
    let open = phone
        .registry
        .open(&drive.id, None, &Cancellation::new())
        .unwrap();
    open.mkdir(ROOT_ID, "only here").unwrap();
    let forbidden = TgError::rpc(403, "CHAT_WRITE_FORBIDDEN", None);
    phone.fake.fail_next("send_text", 100, forbidden.clone());
    phone.fake.fail_next("send_document", 100, forbidden);
    assert!(phone.remove(&drive).is_err());
    phone.assert_kept(&drive);
}

#[test]
fn a_drive_made_on_this_phone_is_not_shared_until_another_device_posts_it() {
    let phone = phone();
    let drive = phone.make("Holidays");
    let shared = |registry: &Registry<FakeTransport>| {
        registry.shared(&drive.id, &Cancellation::new()).unwrap()
    };
    assert!(!shared(&phone.registry));

    // Another phone adds it: the head it finds is not its own.
    let other = tempfile::tempdir().unwrap();
    let other = registry(other.path(), &phone.fake);
    other.adopt(drive.channel_id, &Cancellation::new()).unwrap();
    assert!(shared(&other));
}

/// What is kept of a drive whose folder the PC pointed at another drive's own channel.
fn route_into(folder: &Path, holder: &DriveRecord) {
    let route = ChannelRoute {
        dialog_id: 1,
        channel: ChannelRef {
            id: holder.channel_id,
            access_hash: holder.access_hash,
        },
        node_id: None,
    };
    let routing = RemoteRouting {
        folder_channels: BTreeMap::from([("Shared".to_owned(), route)]),
        ..RemoteRouting::default()
    };
    let json = serde_json::to_vec(&routing).unwrap();
    std::fs::write(folder.join("routes.json"), json).unwrap();
}

#[test]
fn a_channel_another_drive_keeps_folder_files_in_is_not_deleted() {
    let phone = phone();
    let (holder, borrower) = (phone.make("Holder"), phone.make("Borrower"));
    route_into(&phone.folder(&borrower), &holder);

    let refused = phone.delete(&holder);

    assert_eq!(refused.unwrap_err().code, ErrorCode::InUse);
    phone.assert_kept(&holder);
    assert_eq!(phone.fake.calls("delete_channel"), 0);
    // Once the other drive has left this phone it no longer holds this one back.
    phone.remove(&borrower).unwrap();
    phone.delete(&holder).unwrap();
    phone.assert_gone(&holder);
}

#[test]
fn the_file_list_of_a_drive_never_opened_here_names_the_channel_it_uses() {
    let first = phone();
    let (holder, borrower) = (first.make("Holder"), first.make("Borrower"));
    route_into(&first.folder(&borrower), &holder);
    let open = first
        .registry
        .open(&borrower.id, None, &Cancellation::new())
        .unwrap();
    open.mkdir(ROOT_ID, "Shared").unwrap();
    let sent = first.registry.sync(&borrower.id, &Cancellation::new());
    assert_eq!(sent.unwrap(), SyncState::UpToDate);

    let dir = tempfile::tempdir().unwrap();
    let second = registry(dir.path(), &first.fake);
    for drive in [&holder, &borrower] {
        second
            .adopt(drive.channel_id, &Cancellation::new())
            .unwrap();
    }
    let refused = second.delete_everywhere(&holder.id, &|| Ok(()), &Cancellation::new());

    assert_eq!(refused.unwrap_err().code, ErrorCode::InUse);
    assert_eq!(first.fake.calls("delete_channel"), 0);
}

/// Delete `drive`'s channel from outside, as another device does.
async fn delete_elsewhere(phone: &Phone, drive: &DriveRecord) {
    let channel = ChannelRef {
        id: drive.channel_id,
        access_hash: drive.access_hash,
    };
    phone.fake.delete_channel(channel).await.unwrap();
}

#[tokio::test]
async fn a_drive_whose_channel_is_gone_holds_nothing_back() {
    for (code, name) in GONE_ANSWERS {
        let phone = phone();
        let (holder, other) = (phone.make("Holder"), phone.make("Other"));
        delete_elsewhere(&phone, &other).await;
        // Telegram refuses to read a deleted channel; the fake would answer an empty one.
        phone
            .fake
            .fail_next("pinned_messages", 1, TgError::rpc(code, name, None));

        let deleted = phone.delete(&holder);

        assert!(deleted.is_ok(), "{name}: {deleted:?}");
        phone.assert_gone(&holder);
    }
}

#[test]
fn a_file_list_that_cannot_be_read_refuses_and_says_why() {
    let phone = phone();
    let (holder, _) = (phone.make("Holder"), phone.make("Other"));
    let private = || TgError::rpc(406, "CHANNEL_PRIVATE", None);
    for (error, code) in [
        (TgError::Io("reset".into()), ErrorCode::NetworkTransient),
        (
            TgError::rpc(420, "FLOOD_WAIT", Some(30)),
            ErrorCode::FloodWait,
        ),
        // Still one of the account's channels: only the access failed.
        (private(), ErrorCode::Telegram),
    ] {
        phone.fake.fail_next("pinned_messages", 1, error.clone());
        assert_eq!(phone.delete(&holder).unwrap_err().code, code, "{error}");
        phone.assert_kept(&holder);
    }
    // Nor when Telegram cannot say whether the channel is still there.
    phone.fake.fail_next("pinned_messages", 1, private());
    phone
        .fake
        .fail_next("owned_channels", 1, TgError::Io("reset".into()));
    assert_eq!(
        phone.delete(&holder).unwrap_err().code,
        ErrorCode::NetworkTransient
    );
    phone.assert_kept(&holder);
    assert_eq!(phone.fake.calls("delete_channel"), 0);
}

/// Post and pin `text` in the drive's channel, as another device does.
async fn pin(fake: &FakeTransport, drive: &DriveRecord, text: &str) {
    let channel = ChannelRef {
        id: drive.channel_id,
        access_hash: drive.access_hash,
    };
    let sent = fake.send_text(channel, text).await.unwrap();
    fake.pin_message(channel, sent.id).await.unwrap();
}

/// A list in a format this build cannot read may name the channel, whatever an older one says.
#[tokio::test]
async fn a_file_list_in_a_newer_format_refuses_the_deletion() {
    for older_list in [true, false] {
        let phone = phone();
        let (holder, other) = (phone.make("Holder"), phone.make("Other"));
        if older_list {
            let channel = ChannelRef {
                id: other.channel_id,
                access_hash: other.access_hash,
            };
            let storage = TelegramStorage::new(
                phone.fake.clone(),
                channel,
                StorageConfig::default(),
                CancellationToken::new(),
            );
            let store = SnapshotStore::new(storage, None);
            store.publish(b"catalog", 1).await.unwrap();
        }
        pin(&phone.fake, &other, r#"telefs:1 head {"v":3,"lists":{}}"#).await;

        let refused = phone.delete(&holder);

        let code = refused.map_err(|error| error.code);
        assert_eq!(code, Err(ErrorCode::UnsupportedSchema), "{older_list}");
        assert!(phone.registry.drives().unwrap().contains(&holder));
        assert_eq!(phone.fake.calls("delete_channel"), 0);
    }
}

#[tokio::test]
async fn a_pinned_message_that_is_not_a_file_list_holds_nothing_back() {
    let phone = phone();
    let (holder, other) = (phone.make("Holder"), phone.make("Other"));
    for text in ["hello", "telefs:1 head nonsense", "telefs:1 head {}"] {
        pin(&phone.fake, &other, text).await;
    }

    phone.delete(&holder).unwrap();

    phone.assert_gone(&holder);
}

/// The app died after the record's app data went, before the record did.
fn die_in_the_local_half(result: impl FnOnce(&dyn Fn() -> Done) -> Done) {
    let died = result(&|| Err(ErrorCode::Io.into()));
    assert_eq!(died.unwrap_err().code, ErrorCode::Io);
}

#[test]
fn a_delete_cut_off_is_finished_at_the_next_start() {
    let phone = phone();
    let (drive, other) = (phone.make("Holidays"), phone.make("Work"));
    die_in_the_local_half(|forget| {
        phone
            .registry
            .delete_everywhere(&drive.id, forget, &Cancellation::new())
    });
    // As far as a removal of the folder can get: the file list went, so it cannot be opened.
    std::fs::remove_dir_all(phone.folder(&drive).join("vol")).unwrap();

    let again = registry(phone.dir.path(), &phone.fake);
    let forgot = Cell::new(0);
    let forget = |id: &str| {
        assert_eq!(id, drive.id);
        forgot.set(forgot.get() + 1);
        Ok(())
    };
    again.finish_removals(&forget);
    assert_eq!(forgot.get(), 1);
    assert_eq!(again.drives().unwrap(), [other]);
    assert!(!phone.folder(&drive).exists());
    // Nothing is left to finish.
    again.finish_removals(&forget);
    assert_eq!(forgot.get(), 1);
}

#[test]
fn a_removal_cut_off_is_finished_at_the_next_start() {
    let phone = phone();
    let drive = phone.make("Holidays");
    die_in_the_local_half(|forget| {
        phone
            .registry
            .remove_from_phone(&drive.id, forget, &Cancellation::new())
    });

    let again = registry(phone.dir.path(), &phone.fake);
    again.finish_removals(&|_| Ok(()));
    assert!(again.drives().unwrap().is_empty());
    assert!(!phone.folder(&drive).exists());
    assert!(phone.channel_exists(&drive), "Telegram was touched");
}

#[tokio::test]
async fn a_removal_that_failed_is_not_finished_over_a_file_saved_since() {
    let phone = phone();
    let drive = phone.make("Holidays");
    die_in_the_local_half(|forget| {
        phone
            .registry
            .remove_from_phone(&drive.id, forget, &Cancellation::new())
    });
    // The app lived on, and the drive was used again.
    phone.write(&drive, "since").await;

    let again = registry(phone.dir.path(), &phone.fake);
    again.finish_removals(&|_| Ok(()));
    phone.assert_kept(&drive);
    // Nor later, once that file is sent: the person was told the removal failed.
    phone.upload(&drive).await;
    again.finish_removals(&|_| Ok(()));
    phone.assert_kept(&drive);
}
