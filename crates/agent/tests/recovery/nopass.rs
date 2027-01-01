//! Taking a drive's password off this PC: see docs/rust/RECOVERY.md.

use super::*;
use telefs_core::volume::encrypted_files;

impl Pc {
    async fn remove_password(&self, id: &str, password: &str) -> Result<(), ErrorBody> {
        self.agent
            .handle(RequestBody::RemovePassword {
                drive: id.into(),
                password: Secret::new(password),
            })
            .await
            .map(|_| ())
    }

    async fn info(&self, id: &str) -> DriveInfo {
        match self.ok(RequestBody::ListDrives).await {
            ResponseBody::Drives { drives } => drives.into_iter().find(|d| d.id == id).unwrap(),
            other => panic!("{other:?}"),
        }
    }

    /// The newest head, as its message has it.
    async fn posted(&self, id: &str) -> serde_json::Value {
        let pinned = self.transport.pinned_messages(self.channel(id)).await;
        let text = pinned.unwrap()[0].text.clone();
        serde_json::from_str(text.strip_prefix(HEAD).unwrap()).unwrap()
    }

    /// Whether the newest head has the drive's key in the clear.
    async fn key_posted(&self, id: &str) -> bool {
        self.posted(id).await.get("open_key").is_some()
    }

    fn volume(&self) -> Vol {
        self.mounter.mounted.lock().unwrap().last().unwrap().clone()
    }

    /// How many files of the drive only the key can read.
    fn sealed_files(&self, id: &str) -> usize {
        encrypted_files(&self.paths.volume_dir(id)).unwrap().len()
    }

    async fn unmount(&self, id: &str) {
        self.ok(RequestBody::Unmount { drive: id.into() }).await;
    }

    /// An encrypted drive, mounted, with `/old.txt` uploaded and backed up.
    async fn drive_with_a_file(&self) -> String {
        let id = self.encrypted_drive().await;
        write_file(&self.volume(), "/old.txt", b"from before").await;
        settled(self, &id).await;
        self.backup(&id).await;
        id
    }

    fn has_secret(&self, name: &str) -> bool {
        self.secrets.get(name).unwrap().is_some()
    }
}

async fn read(volume: &Vol, path: &str) -> Vec<u8> {
    let handle = volume.open_file(path).unwrap();
    let data = volume.read(handle, 0, 64).await.unwrap();
    volume.close(handle).unwrap();
    data.to_vec()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn removing_keeps_old_files_open_and_sends_new_ones_in_the_clear() {
    let mut pc = pc(&telegram()).await;
    let id = pc.drive_with_a_file().await;
    pc.ok(RequestBody::ChangePassword {
        drive: id.clone(),
        old: Secret::new(OLD),
        new: Secret::new(OLD),
        hint: Some(Secret::new("the usual one")),
    })
    .await;
    pc.new_key(&id).await;
    pc.change(&id, OLD, RecoveryChange::TrustThisPc(true))
        .await
        .unwrap();
    let (remembered, recovery) = (format!("drive-password-{id}"), format!("recovery-{id}"));
    pc.secrets.put(&remembered, OLD.as_bytes()).unwrap();

    let wrong = pc.remove_password(&id, WRONG).await;
    assert_eq!(code(wrong), ErrorCode::Locked);
    assert!(!pc.info(&id).await.password_removed);
    assert!(!pc.key_posted(&id).await);
    assert!(pc.has_secret(&remembered) && pc.has_secret(&recovery));

    pc.remove_password(&id, OLD).await.unwrap();
    let info = pc.info(&id).await;
    assert!(info.password_removed && info.encrypted);
    assert_eq!(info.password_hint, None);
    assert!(!pc.has_secret(&remembered) && !pc.has_secret(&recovery));
    assert_eq!(pc.recovery(&id).await, on(false, false, false));
    let head = pc.posted(&id).await;
    assert!(head.get("open_key").is_some(), "{head}");
    assert!(head.get("password_hint").is_none(), "{head}");
    assert!(pc.envelopes(&id).await.is_empty());

    // The drive that is mounted now sends in the clear.
    write_file(&pc.volume(), "/new.txt", b"from after").await;
    settled(&pc, &id).await;
    assert_eq!(pc.sealed_files(&id), 1);

    pc.unmount(&id).await;
    pc.restart().await;
    assert_eq!(pc.info(&id).await.state, DriveState::Stopped);
    pc.mount(&id).await;
    assert_eq!(read(&pc.volume(), "/old.txt").await, b"from before");
    assert_eq!(read(&pc.volume(), "/new.txt").await, b"from after");
    pc.agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pc_that_never_saw_the_drive_opens_it_with_no_password() {
    let telegram = telegram();
    let owner = pc(&telegram).await;
    let id = owner.drive_with_a_file().await;
    owner.remove_password(&id, OLD).await.unwrap();
    write_file(&owner.volume(), "/new.txt", b"from after").await;
    settled(&owner, &id).await;
    owner.backup(&id).await;
    let channel = owner.channel(&id).id;
    owner.agent.shutdown().await;

    let new = pc(&telegram).await;
    let id = new.add(Some(channel)).await;
    let info = new.info(&id).await;
    assert!(info.password_removed);
    assert_eq!(info.state, DriveState::Stopped);
    new.mount(&id).await;
    assert_eq!(read(&new.volume(), "/old.txt").await, b"from before");
    assert_eq!(read(&new.volume(), "/new.txt").await, b"from after");

    // It publishes too: the field stays, and so does what the old password opens.
    new.backup(&id).await;
    let head = new.posted(&id).await;
    assert!(head.get("open_key").is_some(), "{head}");
    assert!(head["key_envelope"].is_array(), "{head}");
    new.agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pc_that_had_the_drive_locked_opens_it_once_another_removes_the_password() {
    let telegram = telegram();
    let owner = pc(&telegram).await;
    let id = owner.drive_with_a_file().await;
    let channel = owner.channel(&id).id;

    // One was unlocked there once, one is only added.
    let added = pc(&telegram).await;
    let unopened = added.add(Some(channel)).await;
    let mut other = pc(&telegram).await;
    let theirs = other.add(Some(channel)).await;
    other.encrypt(&theirs, true).await;
    other.restart().await;
    assert_eq!(other.info(&theirs).await.state, DriveState::Locked);

    owner.remove_password(&id, OLD).await.unwrap();
    owner.agent.shutdown().await;

    other.mount(&theirs).await;
    assert!(other.info(&theirs).await.password_removed);
    assert_eq!(read(&other.volume(), "/old.txt").await, b"from before");
    other.agent.shutdown().await;

    added.mount(&unopened).await;
    assert!(added.info(&unopened).await.password_removed);
    assert_eq!(read(&added.volume(), "/old.txt").await, b"from before");
    added.agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_older_release_drops_the_key_and_the_next_backup_puts_it_back() {
    let pc = pc(&telegram()).await;
    let id = pc.drive_with_a_file().await;
    pc.remove_password(&id, OLD).await.unwrap();

    let older = pc.publish_without_the_field(&id).await;
    let cursor = pc.paths.drive_dir(&id).join(BACKUP_CURSOR);
    let own = format!(r#"{{"head_message_id":{older},"catalog_hash":"older"}}"#);
    std::fs::write(cursor, own).unwrap();
    assert!(!pc.key_posted(&id).await);
    assert!(pc.info(&id).await.password_removed);

    pc.backup(&id).await;
    assert!(pc.key_posted(&id).await);
    assert!(pc.posted(&id).await["key_envelope"].is_array());
    pc.agent.shutdown().await;
}

/// Anyone who can post in the channel can write the field.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_planted_key_changes_nothing() {
    let telegram = telegram();
    let mut owner = pc(&telegram).await;
    let id = owner.drive_with_a_file().await;
    let channel = owner.channel(&id);
    let mut head = owner.posted(&id).await;
    let (previous, _) = owner.head(&id).await.0;
    head["seq"] = (head["seq"].as_u64().unwrap() + 1).into();
    let snapshot = head["snapshot"].clone();
    head["prev"] = serde_json::json!([previous, snapshot]);
    head["open_key"] = serde_json::to_value([7_u8; 32]).unwrap();
    let text = format!("{HEAD}{head}");
    let message = telegram.send_text(channel, &text).await.unwrap();
    telegram.pin_message(channel, message.id).await.unwrap();

    owner.restart().await;
    assert_eq!(owner.info(&id).await.state, DriveState::Locked);
    assert!(!owner.info(&id).await.password_removed);
    let mounted = owner
        .agent
        .handle(RequestBody::Mount { drive: id.clone() })
        .await;
    assert_eq!(code(mounted), ErrorCode::Locked);
    owner.unlock(&id, OLD).await.unwrap();
    owner.mount(&id).await;
    assert!(!owner.info(&id).await.password_removed);

    let new = pc(&telegram).await;
    let theirs = new.add(Some(channel.id)).await;
    assert!(!new.info(&theirs).await.password_removed);
    new.agent.shutdown().await;
    owner.agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_removal_cut_short_leaves_a_drive_that_opens() {
    let mut pc = pc(&telegram()).await;
    let id = pc.drive_with_a_file().await;

    // Refused at the list's upload, then at the pin: the old password still opens it.
    for op in ["send_document", "pin_message"] {
        let refused = TgError::rpc(400, "MEDIA_INVALID", None);
        pc.transport.fail_next(op, 1, refused);
        assert!(pc.remove_password(&id, OLD).await.is_err(), "{op}");
        assert!(!pc.info(&id).await.password_removed, "{op}");
        pc.unmount(&id).await;
        pc.restart().await;
        assert_eq!(pc.info(&id).await.state, DriveState::Locked, "{op}");
        pc.unlock(&id, OLD).await.unwrap();
        pc.mount(&id).await;
        assert_eq!(read(&pc.volume(), "/old.txt").await, b"from before");
    }

    // Stopped after the channel took it and before this PC wrote it down.
    pc.remove_password(&id, OLD).await.unwrap();
    let drive_dir = pc.paths.drive_dir(&id);
    pc.unmount(&id).await;
    pc.agent.shutdown().await;
    std::fs::remove_file(drive_dir.join("open.key")).unwrap();
    std::fs::write(drive_dir.join("hint.txt"), "the usual one").unwrap();
    pc.start().await;
    let info = pc.info(&id).await;
    assert!(info.password_removed);
    assert_eq!(info.state, DriveState::Stopped);
    assert_eq!(info.password_hint, None);
    pc.mount(&id).await;
    assert_eq!(read(&pc.volume(), "/old.txt").await, b"from before");
    pc.agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_drive_without_a_password_refuses_what_needs_one() {
    let pc = pc(&telegram()).await;
    let plain = pc.add(None).await;
    let refused = pc.remove_password(&plain, OLD).await.unwrap_err();
    assert_eq!(refused.message, NO_PASSWORD);

    // the same drive from here on: a second one would want the same letter
    let id = plain;
    pc.encrypt(&id, true).await;
    pc.mount(&id).await;
    write_file(&pc.volume(), "/old.txt", b"from before").await;
    settled(&pc, &id).await;
    pc.unmount(&id).await;
    let stopped = pc.remove_password(&id, OLD).await;
    assert_eq!(code(stopped), ErrorCode::Conflict);
    pc.mount(&id).await;
    pc.remove_password(&id, OLD).await.unwrap();

    let again = pc.remove_password(&id, OLD).await.unwrap_err();
    assert_eq!(again.message, NO_PASSWORD);
    let change = pc
        .agent
        .handle(RequestBody::ChangePassword {
            drive: id.clone(),
            old: Secret::new(OLD),
            new: Secret::new(NEW),
            hint: None,
        })
        .await;
    assert_eq!(change.unwrap_err().message, NO_PASSWORD);
    let recovery = pc.change(&id, OLD, RecoveryChange::NewKey).await;
    assert_eq!(recovery.unwrap_err().message, NO_PASSWORD);
    let recover = pc.recover(&id, None, NEW).await;
    assert_eq!(recover.unwrap_err().message, NO_PASSWORD);

    pc.unmount(&id).await;
    for enabled in [true, false] {
        let set = pc
            .agent
            .handle(RequestBody::SetEncryption {
                drive: id.clone(),
                enabled,
                password: Secret::new(NEW),
                hint: None,
            })
            .await;
        assert_eq!(set.unwrap_err().message, PASSWORD_REMOVED, "{enabled}");
    }
    let delete = pc
        .agent
        .handle(RequestBody::RemoveEncryptedFiles { drive: id.clone() })
        .await;
    assert_eq!(delete.unwrap_err().message, PASSWORD_REMOVED);
    assert_eq!(pc.sealed_files(&id), 1, "nothing was deleted");
    pc.agent.shutdown().await;
}
