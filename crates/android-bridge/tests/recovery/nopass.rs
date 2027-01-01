//! Taking a drive's password off the phone: see docs/rust/RECOVERY.md.

use super::*;
use telefs_core::volume::encrypted_files;

const OLD_FILE: &[u8] = b"from before";
const NEW_FILE: &[u8] = b"from after";

/// Create `name` in the open drive, upload it and post the list.
async fn save(drives: &Registry<FakeTransport>, id: &str, name: &str, data: &[u8]) {
    let cancel = Cancellation::new();
    let drive = drives.open(id, None, &cancel).unwrap();
    let file = drive.create_file(ROOT_ID, name).unwrap();
    file.write_at(0, data.to_vec(), &cancel).await.unwrap();
    file.close().unwrap();
    drive.run_uploads(|| true, &cancel).await.unwrap();
    assert_eq!(drives.sync(id, &cancel).unwrap(), SyncState::UpToDate);
}

/// Every file of the drive's root, by name.
async fn read_all(drives: &Registry<FakeTransport>, id: &str) -> Vec<(String, Vec<u8>)> {
    let cancel = Cancellation::new();
    let drive = drives.open(id, None, &cancel).unwrap();
    let mut out = Vec::new();
    for node in drive.list_children(ROOT_ID, 0, 10).unwrap() {
        let file = drive.open(node.id).unwrap();
        let data = file.read_at(0, 100, &cancel).await.unwrap();
        file.close().unwrap();
        out.push((node.name, data));
    }
    out.sort();
    out
}

fn both_files() -> Vec<(String, Vec<u8>)> {
    vec![
        ("a".to_owned(), OLD_FILE.to_vec()),
        ("b".to_owned(), NEW_FILE.to_vec()),
    ]
}

impl Phone {
    fn remove_password(&self, password: &str) -> Result<(), BridgeError> {
        self.drives.remove_password(
            &self.record.id,
            &self.keys,
            &self.secrets,
            password,
            &self.cancel,
        )
    }

    /// Whether the app is told the drive has no password.
    fn removed(drives: &Registry<FakeTransport>) -> bool {
        drives.drives().unwrap()[0].password_removed
    }

    /// The newest head, as its message has it.
    async fn posted(&self) -> serde_json::Value {
        let pinned = self.fake.pinned_messages(self.channel()).await.unwrap();
        serde_json::from_str(pinned[0].text.strip_prefix(HEAD).unwrap()).unwrap()
    }

    fn folder(&self) -> std::path::PathBuf {
        self.dir.path().join("a/drives").join(&self.record.id)
    }

    /// This phone started again.
    fn restarted(&self) -> Registry<FakeTransport> {
        registry(&self.dir.path().join("a"), &self.fake)
    }

    /// Another phone of the account, which added the drive.
    fn another(&self, name: &str) -> Registry<FakeTransport> {
        let other = registry(&self.dir.path().join(name), &self.fake);
        other.adopt(self.record.channel_id, &self.cancel).unwrap();
        other
    }
}

#[tokio::test]
async fn old_and_new_files_open_on_this_phone_with_no_password() {
    let phone = Phone::new();
    let id = phone.record.id.clone();
    save(&phone.drives, &id, "a", OLD_FILE).await;
    phone
        .drives
        .set_password_hint(&id, &phone.keys, FIRST, "the usual one", &phone.cancel)
        .unwrap();
    phone.new_key(FIRST).unwrap();
    phone.trust(FIRST, true).unwrap();

    let wrong = phone.remove_password("not-it-at-all");
    assert_eq!(code(wrong), ErrorCode::BadPassword);
    assert!(!Phone::removed(&phone.drives));
    assert!(phone.posted().await.get("open_key").is_none());

    phone.remove_password(FIRST).unwrap();
    assert!(Phone::removed(&phone.drives));
    assert!(phone.drives.drives().unwrap()[0].encrypted);
    let head = phone.posted().await;
    assert!(head.get("open_key").is_some(), "{head}");
    assert!(head.get("password_hint").is_none(), "{head}");
    assert!(phone.envelopes().await.iter().all(Option::is_none));
    assert_eq!(phone.status(), on(false, false, false));
    let secret = phone.secrets.get(&format!("recovery:{id}")).unwrap();
    assert!(secret.is_none());
    let hint = phone.drives.password_hint(&id, &phone.cancel).unwrap();
    assert_eq!(hint, None);

    save(&phone.drives, &id, "b", NEW_FILE).await;
    let sealed = encrypted_files(&phone.folder().join("vol")).unwrap();
    assert_eq!(sealed.len(), 1, "only the old file is sealed");
    assert_eq!(read_all(&phone.restarted(), &id).await, both_files());
}

#[tokio::test]
async fn a_phone_that_never_saw_the_drive_opens_it_with_no_password() {
    let phone = Phone::new();
    let id = phone.record.id.clone();
    save(&phone.drives, &id, "a", OLD_FILE).await;
    phone.remove_password(FIRST).unwrap();
    save(&phone.drives, &id, "b", NEW_FILE).await;

    let new = phone.another("b");
    assert!(Phone::removed(&new));
    assert_eq!(read_all(&new, &id).await, both_files());
}

#[tokio::test]
async fn a_phone_that_had_the_drive_learns_that_the_password_is_gone() {
    let phone = Phone::new();
    let id = phone.record.id.clone();
    save(&phone.drives, &id, "a", OLD_FILE).await;
    // One added it and never opened it; one has it open.
    phone.another("closed");
    let open = phone.another("open");
    let keys = MemoryKeyStore::new();
    open.open(&id, Some((&keys, FIRST)), &phone.cancel).unwrap();
    let read_only =
        open.remove_password(&id, &keys, &MemorySecretStore::new(), FIRST, &phone.cancel);
    assert_eq!(code(read_only), ErrorCode::ReadOnly);

    phone.remove_password(FIRST).unwrap();
    assert!(!Phone::removed(&open));
    open.sync(&id, &phone.cancel).unwrap();
    assert!(Phone::removed(&open));

    let closed = registry(&phone.dir.path().join("closed"), &phone.fake);
    let expected = vec![("a".to_owned(), OLD_FILE.to_vec())];
    assert_eq!(read_all(&closed, &id).await, expected);
    assert!(Phone::removed(&closed));
}

#[test]
fn a_drive_without_a_password_refuses_what_needs_one() {
    let phone = Phone::new();
    let plain = phone.drives.create("Plain", &phone.cancel).unwrap();
    let refused =
        phone
            .drives
            .remove_password(&plain.id, &phone.keys, &phone.secrets, FIRST, &phone.cancel);
    assert_eq!(code(refused), ErrorCode::WrongState);

    phone.remove_password(FIRST).unwrap();
    assert_eq!(code(phone.remove_password(FIRST)), ErrorCode::WrongState);
    let keys = MemoryKeyStore::new();
    let again = (phone.drives).enable_encryption(&phone.record.id, &keys, SECOND, &phone.cancel);
    assert_eq!(code(again), ErrorCode::PasswordRemoved);
    let change =
        phone
            .drives
            .change_password(&phone.record.id, &phone.keys, FIRST, SECOND, &phone.cancel);
    assert_eq!(code(change), ErrorCode::WrongState);
    assert_eq!(code(phone.new_key(FIRST)), ErrorCode::WrongState);
    assert_eq!(code(phone.trust(FIRST, true)), ErrorCode::WrongState);
    assert_eq!(code(phone.recover(None, SECOND)), ErrorCode::WrongState);
}

#[tokio::test]
async fn an_older_release_drops_the_key_and_the_publisher_puts_it_back() {
    let phone = Phone::new();
    phone.remove_password(FIRST).unwrap();

    let older = phone.publish_as_an_older_release().await;
    // Somebody else's head is never replaced, and the phone goes on without a password.
    phone.drives.sync(&phone.record.id, &phone.cancel).unwrap();
    assert_eq!(phone.head().await.0, older);
    assert!(Phone::removed(&phone.restarted()));

    std::fs::write(phone.folder().join("published"), older.to_string()).unwrap();
    phone.drives.sync(&phone.record.id, &phone.cancel).unwrap();
    let head = phone.posted().await;
    assert!(head.get("open_key").is_some(), "{head}");
    assert!(head["key_envelope"].is_array(), "{head}");
}

#[tokio::test]
async fn a_removal_cut_short_leaves_a_drive_that_opens() {
    let phone = Phone::new();
    let id = phone.record.id.clone();
    save(&phone.drives, &id, "a", OLD_FILE).await;

    // The list did not go: the drive keeps its password.
    phone.fail_the_next_upload();
    assert!(phone.remove_password(FIRST).is_err());
    assert!(!Phone::removed(&phone.drives));
    assert!(phone.posted().await.get("open_key").is_none());
    let locked = phone.restarted().open(&id, None, &phone.cancel);
    assert_eq!(code(locked.map(|_| ())), ErrorCode::KeyUnavailable);

    // The channel took it and this phone stopped before writing it down.
    phone.remove_password(FIRST).unwrap();
    std::fs::remove_file(phone.folder().join("open.key")).unwrap();
    let again = phone.restarted();
    assert!(!Phone::removed(&again));
    let expected = vec![("a".to_owned(), OLD_FILE.to_vec())];
    assert_eq!(read_all(&again, &id).await, expected);
    assert!(Phone::removed(&again));
}

/// Anyone who can post in the channel can write the field.
#[tokio::test]
async fn a_planted_key_changes_nothing() {
    let phone = Phone::new();
    let id = phone.record.id.clone();
    save(&phone.drives, &id, "a", OLD_FILE).await;
    let mut head = phone.posted().await;
    let (previous, _) = phone.head().await;
    head["seq"] = (head["seq"].as_u64().unwrap() + 1).into();
    let snapshot = head["snapshot"].clone();
    head["prev"] = serde_json::json!([previous, snapshot]);
    head["open_key"] = serde_json::to_value([7_u8; 32]).unwrap();
    let text = format!("{HEAD}{head}");
    let message = phone.fake.send_text(phone.channel(), &text).await.unwrap();
    phone
        .fake
        .pin_message(phone.channel(), message.id)
        .await
        .unwrap();

    let new = phone.another("b");
    assert!(!Phone::removed(&new));
    let locked = new.open(&id, None, &phone.cancel);
    assert_eq!(code(locked.map(|_| ())), ErrorCode::KeyUnavailable);
    let keys = MemoryKeyStore::new();
    new.open(&id, Some((&keys, FIRST)), &phone.cancel).unwrap();
    assert!(!Phone::removed(&new));
    phone.drives.sync(&id, &phone.cancel).unwrap();
    assert!(!Phone::removed(&phone.drives));
}
