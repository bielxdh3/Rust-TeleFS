//! Setting a new password on this PC without the old one, against `FakeTransport` and a fake
//! mounter: nothing is mounted, no network.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use telefs_agent::config::Paths;
use telefs_agent::drive::{FileKeyStore, load_drives};
use telefs_agent::mounter::{MountHandle, Mounter};
use telefs_agent::{Agent, AgentDeps, Timings};
use telefs_core::crypto::recovery::{PhoneSecret, RecoveryKey, needs_phone, seal};
use telefs_core::crypto::{KdfParams, KeyStore, MasterKey, unlock_key};
use telefs_core::upgrade::BACKUP_CURSOR;
use telefs_core::volume::Volume;
use telefs_ipc::conn::Handler;
use telefs_ipc::protocol::*;
use telefs_telegram::error::TgError;
use telefs_telegram::secrets::{ApiCreds, MemorySecretStore, SecretStore};
use telefs_telegram::snapshot::{Head, SnapshotStore};
use telefs_telegram::storage::{StorageConfig, TelegramStorage};
use telefs_telegram::testing::FakeTransport;
use telefs_telegram::transport::{ChannelRef, Transport};
use tokio_util::sync::CancellationToken;

type Vol = Volume<TelegramStorage<FakeTransport>>;
type Ag = Agent<FakeTransport, FakeMounter>;

const OLD: &str = "first-password";
const NEW: &str = "second-password";
const WRONG: &str = "not-it-at-all";
const HEAD: &str = "telefs:1 head ";

#[derive(Clone, Default)]
struct FakeMounter {
    mounted: Arc<Mutex<Vec<Vol>>>,
}

struct FakeHandle(String);

impl MountHandle for FakeHandle {
    fn mount_point(&self) -> String {
        self.0.clone()
    }

    fn unmount(&mut self, _timeout: Duration) -> bool {
        true
    }

    fn set_capacity(&mut self, _bytes: u64) {}
}

impl Mounter<TelegramStorage<FakeTransport>> for FakeMounter {
    fn mount(&self, volume: Vol, o: &DriveOptions) -> Result<Box<dyn MountHandle>, String> {
        self.mounted.lock().unwrap().push(volume);
        Ok(Box::new(FakeHandle(o.mount_point.clone())))
    }
}

struct Pc {
    _dir: tempfile::TempDir,
    paths: Paths,
    transport: Arc<FakeTransport>,
    secrets: Arc<MemorySecretStore>,
    mounter: FakeMounter,
    agent: Arc<Ag>,
}

async fn agent(
    paths: &Paths,
    transport: &Arc<FakeTransport>,
    secrets: &Arc<MemorySecretStore>,
) -> (Arc<Ag>, FakeMounter) {
    let mounter = FakeMounter::default();
    let agent = Agent::new(AgentDeps {
        transport: transport.clone(),
        creds: ApiCreds {
            api_id: 12345,
            api_hash: "0123456789abcdef0123456789abcdef".into(),
        },
        secrets: secrets.clone(),
        mounter: mounter.clone(),
        paths: paths.clone(),
        timings: Timings {
            tick: Duration::from_millis(20),
            snapshot_every: Duration::from_secs(3600),
            remote_check_every: Duration::from_secs(3600),
            purge_every: Duration::from_secs(3600),
            schedule_poll: Duration::from_secs(30),
            clock: Default::default(),
            shutdown_timeout: Duration::from_secs(10),
            kdf: KdfParams {
                memory_kib: 8,
                iterations: 1,
                parallelism: 1,
            },
        },
    })
    .unwrap();
    agent.start().await;
    (agent, mounter)
}

fn telegram() -> Arc<FakeTransport> {
    let transport = Arc::new(FakeTransport::new());
    transport.set_authorized(true);
    transport
}

async fn pc(transport: &Arc<FakeTransport>) -> Pc {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().join("agent"));
    let secrets = Arc::new(MemorySecretStore::new());
    let (agent, mounter) = agent(&paths, transport, &secrets).await;
    Pc {
        _dir: dir,
        paths,
        transport: transport.clone(),
        secrets,
        mounter,
        agent,
    }
}

impl Pc {
    /// Stop the agent and start it again: encrypted drives are locked.
    async fn restart(&mut self) {
        self.agent.shutdown().await;
        (self.agent, self.mounter) = agent(&self.paths, &self.transport, &self.secrets).await;
    }

    async fn ok(&self, body: RequestBody) -> ResponseBody {
        self.agent
            .handle(body)
            .await
            .unwrap_or_else(|e| panic!("request failed: {e:?}"))
    }

    async fn add(&self, channel: Option<i64>) -> String {
        let add = AddDrive {
            name: "secret".into(),
            channel,
            options: DriveOptions {
                mount_point: "X:".into(),
                label: "TeleFS".into(),
                cache_limit: 1 << 30,
                read_cache: true,
                cache_unlimited: false,
                cache_retention: Default::default(),
                cache_dir: None,
                auto_mount: false,
                size_bytes: DEFAULT_DRIVE_SIZE_BYTES,
                preview_limit: DEFAULT_PREVIEW_BYTES,
                write_buffer_mb: None,
                remember_password: false,
            },
        };
        match self.ok(RequestBody::AddDrive(add)).await {
            ResponseBody::Drive(drive) => drive.id,
            other => panic!("{other:?}"),
        }
    }

    async fn encrypt(&self, id: &str, enabled: bool) {
        self.ok(RequestBody::SetEncryption {
            drive: id.into(),
            enabled,
            password: Secret::new(OLD),
            hint: None,
        })
        .await;
    }

    async fn mount(&self, id: &str) {
        self.ok(RequestBody::Mount { drive: id.into() }).await;
    }

    /// A new drive with the password `OLD`, mounted.
    async fn encrypted_drive(&self) -> String {
        let id = self.add(None).await;
        self.encrypt(&id, true).await;
        self.mount(&id).await;
        id
    }

    async fn backup(&self, id: &str) {
        self.ok(RequestBody::SnapshotNow { drive: id.into() }).await;
    }

    async fn recovery(&self, id: &str) -> RecoveryInfo {
        match self.ok(RequestBody::GetRecovery { drive: id.into() }).await {
            ResponseBody::Recovery { info, key: None } => info,
            other => panic!("{other:?}"),
        }
    }

    /// The recovery key the change made, if it made one.
    async fn change(
        &self,
        id: &str,
        password: &str,
        change: RecoveryChange,
    ) -> Result<Option<String>, ErrorBody> {
        let reply = self
            .agent
            .handle(RequestBody::SetRecovery {
                drive: id.into(),
                password: Secret::new(password),
                change,
            })
            .await?;
        let text = format!("{reply:?}");
        match reply {
            ResponseBody::Recovery { key, .. } => Ok(key.map(|key| {
                assert!(!text.contains(key.expose()), "the key is in Debug output");
                key.expose().to_owned()
            })),
            other => panic!("{other:?}"),
        }
    }

    async fn new_key(&self, id: &str) -> String {
        let made = self.change(id, OLD, RecoveryChange::NewKey).await.unwrap();
        made.expect("a key to write down")
    }

    async fn recover(&self, id: &str, key: Option<&str>, new: &str) -> Result<(), ErrorBody> {
        self.agent
            .handle(RequestBody::RecoverDrive {
                drive: id.into(),
                key: key.map(Secret::new),
                new: Secret::new(new),
            })
            .await
            .map(|_| ())
    }

    async fn unlock(&self, id: &str, password: &str) -> Result<(), ErrorBody> {
        self.agent
            .handle(RequestBody::UnlockDrive {
                drive: id.into(),
                password: Secret::new(password),
            })
            .await
            .map(|_| ())
    }

    fn channel(&self, id: &str) -> ChannelRef {
        let record = load_drives(&self.paths.drives_file())
            .unwrap()
            .into_iter()
            .find(|record| record.id == id)
            .unwrap();
        ChannelRef {
            id: record.channel_id,
            access_hash: record.access_hash,
        }
    }

    fn keys(&self, id: &str) -> FileKeyStore {
        FileKeyStore(self.paths.drive_dir(id).join("key.bin"))
    }

    /// The channel's head and the recovery envelope it carries.
    async fn head(&self, id: &str) -> ((i32, Head), Option<Vec<u8>>) {
        store(&self.transport, self.channel(id), None)
            .latest_with_recovery()
            .await
            .unwrap()
            .expect("a head")
    }

    /// The recovery envelope of every head the channel still has.
    async fn envelopes(&self, id: &str) -> Vec<Vec<u8>> {
        let pinned = self.transport.pinned_messages(self.channel(id)).await;
        pinned
            .unwrap()
            .iter()
            .filter_map(|message| message.text.strip_prefix(HEAD))
            .filter_map(|json| {
                let head: serde_json::Value = serde_json::from_str(json).unwrap();
                head.get("recovery")
                    .map(|it| serde_json::from_value(it.clone()).unwrap())
            })
            .collect()
    }

    /// Post the current head again as a release from before recovery writes it.
    async fn publish_without_the_field(&self, id: &str) -> i32 {
        let ((previous, mut head), _) = self.head(id).await;
        head.seq += 1;
        head.prev = Some((previous, head.snapshot.clone()));
        let text = format!("{HEAD}{}", serde_json::to_string(&head).unwrap());
        let channel = self.channel(id);
        let message = self.transport.send_text(channel, &text).await.unwrap();
        self.transport
            .pin_message(channel, message.id)
            .await
            .unwrap();
        message.id
    }
}

fn store(
    transport: &Arc<FakeTransport>,
    channel: ChannelRef,
    key: Option<MasterKey>,
) -> SnapshotStore<FakeTransport> {
    let storage = TelegramStorage::new(
        transport.clone(),
        channel,
        StorageConfig::default(),
        CancellationToken::new(),
    );
    SnapshotStore::new(storage, key)
}

fn on(key: bool, this_pc: bool, both: bool) -> RecoveryInfo {
    RecoveryInfo { key, this_pc, both }
}

fn code<T: std::fmt::Debug>(result: Result<T, ErrorBody>) -> ErrorCode {
    result.unwrap_err().code
}

fn another_key() -> String {
    RecoveryKey::new().unwrap().text().to_string()
}

async fn write_file(vol: &Vol, path: &str, data: &[u8]) {
    let handle = vol.create(path).unwrap();
    vol.write(handle, 0, data).await.unwrap();
    vol.close(handle).unwrap();
}

async fn settled(pc: &Pc, id: &str) {
    // The bound only stops a real hang from blocking the suite.
    let end = Instant::now() + Duration::from_secs(120);
    loop {
        let drive = Some(id.to_owned());
        let ResponseBody::Transfers { transfers } = pc.ok(RequestBody::Transfers { drive }).await
        else {
            panic!()
        };
        let stats = transfers[0].stats;
        if stats.confirmed_bytes > 0
            && stats.pending_bytes == 0
            && stats.staged == 0
            && stats.queued == 0
        {
            return;
        }
        assert!(Instant::now() < end, "timed out waiting for uploads");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The phone seals a recovery envelope into the head it publishes. A PC that backs the drive up
/// afterwards, with the same password or a new one, must leave it there.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_head_written_by_the_phones_code_keeps_its_recovery() {
    let telegram = telegram();
    let first = pc(&telegram).await;
    let id = first.encrypted_drive().await;
    first.backup(&id).await;
    let (channel, keys) = (first.channel(&id), first.keys(&id));
    let master = unlock_key(&keys, OLD).unwrap();
    let envelope = seal(&master, &RecoveryKey::new().unwrap(), None, channel.id).unwrap();
    first.agent.shutdown().await;
    // What the phone does: the same file list, published with the envelope.
    let phone = store(&telegram, channel, Some(master.clone()));
    let catalog = phone.restore().await.unwrap();
    store(&telegram, channel, Some(master))
        .with_key_envelope(keys.load().unwrap())
        .with_recovery(Some(envelope.clone()))
        .publish(&catalog, 1)
        .await
        .unwrap();

    let second = pc(&telegram).await;
    let id = second.add(Some(channel.id)).await;
    second.encrypt(&id, true).await;
    second.mount(&id).await;
    second.backup(&id).await;
    assert_eq!(second.head(&id).await.1, Some(envelope.clone()));

    second
        .ok(RequestBody::ChangePassword {
            drive: id.clone(),
            old: Secret::new(OLD),
            new: Secret::new(NEW),
            hint: None,
        })
        .await;
    second.backup(&id).await;
    assert_eq!(second.head(&id).await.1, Some(envelope));
    second.agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_recovery_key_sets_a_new_password_without_the_old_one() {
    let mut pc = pc(&telegram()).await;
    let id = pc.encrypted_drive().await;
    assert_eq!(pc.recovery(&id).await, on(false, false, false));
    let refused = pc.change(&id, WRONG, RecoveryChange::NewKey).await;
    assert_eq!(code(refused), ErrorCode::Locked);

    let key = pc.new_key(&id).await;
    assert_eq!(pc.recovery(&id).await, on(true, false, false));
    let envelope = pc.head(&id).await.1.expect("published");
    assert!(!needs_phone(&envelope).unwrap());

    pc.restart().await;
    let wrong = pc.recover(&id, Some(&another_key()), NEW).await;
    assert_eq!(code(wrong), ErrorCode::Locked);
    let typo = pc.recover(&id, Some("not a key"), NEW).await;
    assert_eq!(code(typo), ErrorCode::BadRequest);
    let short = pc.recover(&id, Some(&key), "short").await;
    assert_eq!(code(short), ErrorCode::BadRequest);
    pc.recover(&id, Some(&key), NEW).await.unwrap();

    pc.restart().await;
    assert_eq!(code(pc.unlock(&id, OLD).await), ErrorCode::Locked);
    pc.unlock(&id, NEW).await.unwrap();
    pc.mount(&id).await;
    pc.backup(&id).await;
    let ((_, head), recovery) = pc.head(&id).await;
    assert_eq!(head.key_envelope, pc.keys(&id).load().unwrap());
    assert_eq!(recovery, Some(envelope));
    pc.agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn this_pc_alone_sets_a_new_password_and_publishes_nothing_of_it() {
    let mut pc = pc(&telegram()).await;
    let id = pc.encrypted_drive().await;
    let refused = pc
        .change(&id, WRONG, RecoveryChange::TrustThisPc(true))
        .await;
    assert_eq!(code(refused), ErrorCode::Locked);
    let made = pc.change(&id, OLD, RecoveryChange::TrustThisPc(true)).await;
    assert_eq!(made.unwrap(), None);
    assert_eq!(pc.recovery(&id).await, on(false, true, false));
    pc.backup(&id).await;
    assert!(pc.envelopes(&id).await.is_empty());

    pc.restart().await;
    let no_key = pc.recover(&id, Some(&another_key()), NEW).await;
    assert_eq!(code(no_key), ErrorCode::NotFound);
    pc.recover(&id, None, NEW).await.unwrap();
    pc.restart().await;
    pc.unlock(&id, NEW).await.unwrap();

    let off = pc
        .change(&id, NEW, RecoveryChange::TrustThisPc(false))
        .await;
    assert_eq!(off.unwrap(), None);
    assert_eq!(pc.recovery(&id).await, on(false, false, false));
    pc.restart().await;
    assert_eq!(code(pc.recover(&id, None, OLD).await), ErrorCode::Locked);
    pc.agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn with_both_required_neither_alone_is_enough() {
    let telegram = telegram();
    let mut first_pc = pc(&telegram).await;
    let id = first_pc.encrypted_drive().await;
    let first = first_pc.new_key(&id).await;
    let trusted = first_pc
        .change(&id, OLD, RecoveryChange::TrustThisPc(true))
        .await;
    trusted.unwrap();

    let both = RecoveryChange::RequireBoth(true);
    let second = first_pc.change(&id, OLD, both).await.unwrap().unwrap();
    assert_ne!(first, second);
    assert_eq!(first_pc.recovery(&id).await, on(true, true, true));
    assert_eq!(first_pc.change(&id, OLD, both).await.unwrap(), None);
    // The PC no longer keeps the master key, and no head left has an envelope of one method.
    let master = unlock_key(&first_pc.keys(&id), OLD).unwrap();
    let kept = first_pc.secrets.get(&format!("recovery-{id}")).unwrap();
    assert_ne!(kept.unwrap(), *PhoneSecret::Master(master).to_bytes());
    for envelope in first_pc.envelopes(&id).await {
        assert!(needs_phone(&envelope).unwrap(), "one method still opens it");
    }
    for change in [
        RecoveryChange::RemoveKey,
        RecoveryChange::TrustThisPc(false),
    ] {
        let refused = first_pc.change(&id, OLD, change).await;
        assert_eq!(code(refused), ErrorCode::Conflict, "{change:?}");
    }

    let other = pc(&telegram).await;
    let there = other.add(Some(first_pc.channel(&id).id)).await;
    assert_eq!(other.recovery(&there).await, on(true, false, true));
    let key_alone = other.recover(&there, Some(&second), NEW).await;
    assert_eq!(code(key_alone), ErrorCode::Locked);
    other.agent.shutdown().await;

    first_pc.restart().await;
    let pc_alone = first_pc.recover(&id, None, NEW).await;
    assert_eq!(code(pc_alone), ErrorCode::Locked);
    let old_key = first_pc.recover(&id, Some(&first), NEW).await;
    assert_eq!(code(old_key), ErrorCode::Locked);
    first_pc.recover(&id, Some(&second), NEW).await.unwrap();

    // Without the requirement each is enough again, with a new key.
    first_pc.mount(&id).await;
    let off = RecoveryChange::RequireBoth(false);
    let third = first_pc.change(&id, NEW, off).await.unwrap().unwrap();
    assert_eq!(first_pc.recovery(&id).await, on(true, true, false));
    first_pc.restart().await;
    first_pc.recover(&id, None, OLD).await.unwrap();
    first_pc.restart().await;
    first_pc.recover(&id, Some(&third), NEW).await.unwrap();
    first_pc.agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_pc_recovers_with_the_key_and_reads_the_files_as_they_are() {
    let telegram = telegram();
    let owner = pc(&telegram).await;
    let id = owner.encrypted_drive().await;
    let volume = owner.mounter.mounted.lock().unwrap()[0].clone();
    write_file(&volume, "/a.txt", b"kept").await;
    settled(&owner, &id).await;
    let key = owner.new_key(&id).await;
    let channel = owner.channel(&id).id;
    owner.agent.shutdown().await;

    let new = pc(&telegram).await;
    let id = new.add(Some(channel)).await;
    assert_eq!(new.recovery(&id).await, on(true, false, false));
    new.recover(&id, Some(&key), NEW).await.unwrap();
    new.mount(&id).await;
    let volume = new.mounter.mounted.lock().unwrap()[0].clone();
    let handle = volume.open_file("/a.txt").unwrap();
    assert_eq!(volume.read(handle, 0, 4).await.unwrap(), b"kept");
    volume.close(handle).unwrap();
    new.agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn recovery_is_set_up_only_on_a_mounted_drive_with_nothing_uploading() {
    let pc = pc(&telegram()).await;
    let id = pc.add(None).await;
    let plain = pc.change(&id, OLD, RecoveryChange::NewKey).await;
    assert_eq!(code(plain), ErrorCode::Conflict);
    assert_eq!(pc.recovery(&id).await, on(false, false, false));
    pc.encrypt(&id, true).await;
    let stopped = pc.change(&id, OLD, RecoveryChange::NewKey).await;
    assert_eq!(code(stopped), ErrorCode::Conflict);

    pc.mount(&id).await;
    pc.transport.close_gate("save_file_part");
    pc.transport.close_gate("send_document");
    let volume = pc.mounter.mounted.lock().unwrap()[0].clone();
    write_file(&volume, "/a.bin", &[1; 4096]).await;
    let uploading = pc.change(&id, OLD, RecoveryChange::NewKey).await;
    assert_eq!(code(uploading), ErrorCode::Conflict);
    pc.transport.open_gate("save_file_part");
    pc.transport.open_gate("send_document");
    settled(&pc, &id).await;
    pc.new_key(&id).await;
    assert_eq!(pc.recovery(&id).await, on(true, false, false));

    let removed = pc.change(&id, OLD, RecoveryChange::RemoveKey).await;
    assert_eq!(removed.unwrap(), None);
    assert_eq!(pc.recovery(&id).await, on(false, false, false));
    assert!(pc.envelopes(&id).await.is_empty());
    pc.agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_set_up_that_does_not_reach_the_channel_leaves_nothing_on() {
    let mut pc = pc(&telegram()).await;
    let id = pc.encrypted_drive().await;
    pc.backup(&id).await;
    let refuse = || {
        let refused = TgError::rpc(400, "MEDIA_INVALID", None);
        pc.transport.fail_next("send_document", 1, refused);
    };
    refuse();
    assert!(pc.change(&id, OLD, RecoveryChange::NewKey).await.is_err());
    assert_eq!(pc.recovery(&id).await, on(false, false, false));
    pc.backup(&id).await;
    assert_eq!(pc.recovery(&id).await, on(false, false, false));

    let trusted = pc.change(&id, OLD, RecoveryChange::TrustThisPc(true)).await;
    trusted.unwrap();
    refuse();
    let both = pc.change(&id, OLD, RecoveryChange::RequireBoth(true)).await;
    assert!(both.is_err());
    assert_eq!(pc.recovery(&id).await, on(false, true, false));
    pc.restart().await;
    pc.recover(&id, None, NEW).await.unwrap();
    pc.agent.shutdown().await;
}

/// The head is the only thing an older release touches, and this PC's copy is only the truth
/// while nobody else published over it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_dropped_field_comes_back_and_a_removed_one_stays_removed() {
    let pc = pc(&telegram()).await;
    let id = pc.encrypted_drive().await;
    pc.new_key(&id).await;
    let envelope = pc.head(&id).await.1.expect("published");
    let cursor = pc.paths.drive_dir(&id).join(BACKUP_CURSOR);

    // An older release on this PC published: its cursor names the head as its own.
    let older = pc.publish_without_the_field(&id).await;
    let own = format!(r#"{{"head_message_id":{older},"catalog_hash":"older"}}"#);
    std::fs::write(&cursor, own).unwrap();
    assert_eq!(pc.recovery(&id).await, on(false, false, false));
    pc.backup(&id).await;
    assert_eq!(pc.head(&id).await.1, Some(envelope));

    // Another PC took the key out, and this one only followed it: no catalog of its own there.
    let removed = pc.publish_without_the_field(&id).await;
    std::fs::write(&cursor, format!(r#"{{"head_message_id":{removed}}}"#)).unwrap();
    pc.backup(&id).await;
    pc.backup(&id).await;
    assert_eq!(pc.head(&id).await.1, None);
    pc.agent.shutdown().await;
}

/// Stopped between publishing and recording, the next backup publishes what was there before:
/// a key that was never shown does not stay on.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_set_up_cut_short_is_undone_by_the_next_backup() {
    let pc = pc(&telegram()).await;
    let id = pc.encrypted_drive().await;
    pc.new_key(&id).await;
    // The copy as it is until the set-up ends: what was published before, here nothing.
    std::fs::write(pc.paths.drive_dir(&id).join("recovery"), b"").unwrap();
    pc.backup(&id).await;
    assert_eq!(pc.recovery(&id).await, on(false, false, false));
    pc.agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn changing_the_password_keeps_recovery_and_giving_the_drive_up_forgets_it() {
    let mut pc = pc(&telegram()).await;
    let id = pc.encrypted_drive().await;
    let key = pc.new_key(&id).await;
    let trusted = pc.change(&id, OLD, RecoveryChange::TrustThisPc(true)).await;
    trusted.unwrap();
    pc.ok(RequestBody::ChangePassword {
        drive: id.clone(),
        old: Secret::new(OLD),
        new: Secret::new(NEW),
        hint: None,
    })
    .await;
    pc.backup(&id).await;
    assert_eq!(pc.recovery(&id).await, on(true, true, false));
    pc.restart().await;
    pc.recover(&id, Some(&key), "third-password").await.unwrap();
    pc.restart().await;
    pc.recover(&id, None, "fourth-password").await.unwrap();
    pc.restart().await;
    pc.unlock(&id, "fourth-password").await.unwrap();

    // Removing the drive from this PC takes this PC's secret with it.
    let secret = format!("recovery-{id}");
    assert!(pc.secrets.get(&secret).unwrap().is_some());
    pc.mount(&id).await;
    pc.backup(&id).await;
    pc.ok(RequestBody::Unmount { drive: id.clone() }).await;
    pc.ok(RequestBody::RemoveDrive { drive: id.clone() }).await;
    assert_eq!(pc.secrets.get(&secret).unwrap(), None);
    pc.agent.shutdown().await;
}
