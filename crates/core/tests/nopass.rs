//! A drive whose password was removed: the volume still holds the key, reads what is sealed and
//! sends new files in the clear. See docs/rust/RECOVERY.md.

mod common;

use common::*;
use std::path::Path;
use telefs_core::catalog::NodeId;
use telefs_core::crypto::{KdfParams, MasterKey, MemoryKeyStore, create_key};
use telefs_core::storage::{Fault, Op};
use telefs_core::volume::{VersionRules, Volume, encrypted_files, sealed_part_opens};

const PART: u64 = 1024;

fn key() -> MasterKey {
    let cheap = KdfParams {
        memory_kib: 8,
        iterations: 1,
        parallelism: 1,
    };
    create_key(&MemoryKeyStore::new(), "a password", cheap).unwrap()
}

/// A drive with a password: everything it sends is sealed.
fn sealed_drive() -> Fx {
    Fx::encrypted(PART, 1 << 20, key())
}

/// The same drive once the password is gone, as the app opens it from then on.
fn remove_password(fx: &mut Fx) {
    fx.reopen();
    fx.vol.set_sealing(false);
}

fn id(vol: &Vol, path: &str) -> NodeId {
    vol.stat(path).unwrap().id
}

/// `(file, plaintext bytes)` of what only the key can read.
fn sealed(fx: &Fx) -> Vec<(NodeId, u64)> {
    let mut files = encrypted_files(&fx.root()).unwrap();
    files.sort_unstable();
    files
}

async fn save(fx: &Fx, path: &str, data: &[u8]) {
    let h = match fx.vol.open_file(path) {
        Ok(h) => h,
        Err(_) => fx.vol.create(path).unwrap(),
    };
    fx.vol.write(h, 0, data).await.unwrap();
    fx.vol.close(h).unwrap();
    fx.upload_all().await;
}

async fn read(vol: &Vol, path: &str) -> Vec<u8> {
    let h = vol.open_file(path).unwrap();
    let size = vol.fstat(h).unwrap().size as usize;
    let data = vol.read(h, 0, size).await.unwrap();
    vol.close(h).unwrap();
    data.to_vec()
}

#[tokio::test]
async fn old_files_stay_sealed_and_new_ones_go_in_the_clear() {
    let mut fx = sealed_drive();
    save(&fx, "/old.bin", &pattern(3000)).await;
    let old = id(&fx.vol, "/old.bin");
    remove_password(&mut fx);

    save(&fx, "/new.bin", &pattern(2500)).await;
    assert_eq!(sealed(&fx), [(old, 3000)], "only the old file is sealed");

    // An edit of a sealed file keeps its mode, so what it did not touch is not sent again.
    let sent = fx.storage.calls(Op::Put);
    save(&fx, "/old.bin", b"edited").await;
    assert_eq!(fx.storage.calls(Op::Put) - sent, 1, "one part changed");
    assert_eq!(sealed(&fx), [(old, 3000)]);

    fx.reopen_with_cold_cache();
    let mut expected = pattern(3000);
    expected[..6].copy_from_slice(b"edited");
    assert_eq!(read(&fx.vol, "/old.bin").await, expected);
    assert_eq!(read(&fx.vol, "/new.bin").await, pattern(2500));
}

#[tokio::test]
async fn a_file_cut_during_its_upload_keeps_one_mode() {
    let mut cfg = config(PART, 1 << 20);
    cfg.max_remote_concurrency = 1;
    let mut fx = Fx::with_config(cfg);
    fx.key = Some(key());
    fx.reopen();
    let h = fx.put_file("/cut.bin", &pattern(3000)).await;
    fx.vol.close(h).unwrap();
    // The second part does not arrive: the first is on the remote, sealed.
    fx.storage.fail_nth(Op::Put, 2, Fault::Transient);
    fx.vol.process_next().await.unwrap();
    assert!(fx.storage.part_count() >= 1);
    fx.storage.clear_faults();
    let cut = id(&fx.vol, "/cut.bin");

    remove_password(&mut fx);
    fx.upload_all().await;
    save(&fx, "/new.bin", b"after").await;

    assert_eq!(sealed(&fx), [(cut, 3000)], "every part of it is sealed");
    fx.reopen_with_cold_cache();
    assert_eq!(read(&fx.vol, "/cut.bin").await, pattern(3000));
    assert_eq!(read(&fx.vol, "/new.bin").await, b"after");
}

#[tokio::test]
async fn versions_and_the_trash_give_back_sealed_files_as_they_were() {
    let mut fx = sealed_drive();
    let rules = VersionRules {
        on: true,
        minutes_apart: 0,
        ..VersionRules::default()
    };
    fx.vol.set_version_rules(&rules).unwrap();
    fx.vol.default_trash_days(30).unwrap();
    save(&fx, "/doc.bin", &pattern(2000)).await;
    save(&fx, "/doc.bin", &[7; 2000]).await;
    save(&fx, "/thrown.bin", &pattern(900)).await;
    fx.vol.delete("/thrown.bin").unwrap();
    remove_password(&mut fx);

    let doc = id(&fx.vol, "/doc.bin");
    let first = fx.vol.versions(doc).unwrap()[0].id;
    fx.vol.restore_version(first).unwrap();
    let thrown = fx.vol.trash().unwrap()[0].id;
    fx.vol.restore(thrown).unwrap();
    fx.vol.rename("/doc.bin", "/moved.bin", false).unwrap();
    save(&fx, "/new.bin", b"after").await;

    assert!(
        sealed(&fx)
            .iter()
            .all(|(node, _)| *node != id(&fx.vol, "/new.bin")),
        "the new file is in the clear"
    );
    fx.reopen_with_cold_cache();
    assert_eq!(read(&fx.vol, "/moved.bin").await, pattern(2000));
    assert_eq!(read(&fx.vol, "/thrown.bin").await, pattern(900));
}

#[tokio::test]
async fn one_bundle_holds_a_sealed_file_and_a_clear_one() {
    let mut fx = Fx::encrypted(32 << 20, 1 << 30, key());
    fx.vol.set_bundle_limit(1 << 20);
    save(&fx, "/old.bin", &[1; 4000]).await;
    let old = id(&fx.vol, "/old.bin");
    remove_password(&mut fx);
    fx.vol.set_bundle_limit(1 << 20);

    for (path, byte) in [("/old.bin", 2), ("/new.bin", 3)] {
        let h = match fx.vol.open_file(path) {
            Ok(h) => h,
            Err(_) => fx.vol.create(path).unwrap(),
        };
        fx.vol.write(h, 0, &[byte; 4000]).await.unwrap();
        fx.vol.close(h).unwrap();
    }
    fx.upload_all().await;

    assert_eq!(sealed(&fx), [(old, 4000)]);
    fx.reopen_with_cold_cache();
    assert_eq!(read(&fx.vol, "/old.bin").await, [2; 4000]);
    assert_eq!(read(&fx.vol, "/new.bin").await, [3; 4000]);
}

#[tokio::test]
async fn a_key_is_tried_on_a_sealed_part_of_the_local_list() {
    let (right, wrong) = (key(), key());
    let mut fx = Fx::encrypted(PART, 1 << 20, right.clone());
    let (root, never) = (fx.root(), fx.dir.path().join("never"));
    let storage = fx.storage.clone();
    let tried = |root: &Path, key: &MasterKey| {
        let (storage, root, key) = (storage.clone(), root.to_owned(), key.clone());
        async move { sealed_part_opens(&root, &*storage, &key).await.unwrap() }
    };
    assert_eq!(
        tried(&root, &right).await,
        None,
        "nothing sealed to try it on"
    );
    save(&fx, "/a.bin", &pattern(1500)).await;
    fx.reopen();

    assert_eq!(tried(&root, &right).await, Some(true));
    assert_eq!(tried(&root, &wrong).await, Some(false));
    assert_eq!(tried(&never, &right).await, None);
}

#[test]
fn the_key_survives_being_written_in_the_clear() {
    let key = key();
    let read = MasterKey::from_clear(&key.to_clear()).unwrap();
    assert!(read == key);
    assert!(MasterKey::from_clear(&[0; 31]).is_none());
}

/// A drive that never had a password seals nothing, whatever the switch says.
#[tokio::test]
async fn a_volume_without_a_key_cannot_be_made_to_seal() {
    let fx = Fx::new(PART, 1 << 20);
    let vol: &Volume<_> = &fx.vol;
    vol.set_sealing(true);
    save(&fx, "/plain.bin", b"plain").await;
    assert_eq!(sealed(&fx), []);
}
