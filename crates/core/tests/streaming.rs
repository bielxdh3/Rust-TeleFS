//! Dirty content kept per block: edits fetch and re-upload only what they touch, and a file's
//! bytes always match a plain in-memory model, whatever mix of writes, truncates, uploads and
//! restarts led there.

mod common;

use common::*;
use telefs_core::crypto::{KdfParams, MasterKey, MemoryKeyStore, create_key};
use telefs_core::storage::Op;

fn new_key() -> MasterKey {
    let params = KdfParams {
        memory_kib: 8,
        iterations: 1,
        parallelism: 1,
    };
    create_key(&MemoryKeyStore::new(), "password1", params).unwrap()
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
}

fn apply_write(model: &mut Vec<u8>, offset: usize, data: &[u8]) {
    if model.len() < offset + data.len() {
        model.resize(offset + data.len(), 0);
    }
    model[offset..offset + data.len()].copy_from_slice(data);
}

async fn check(fx: &Fx, path: &str, model: &[u8], what: &str) {
    let h = fx.vol.open_file(path).unwrap();
    assert_eq!(
        fx.vol.stat(path).unwrap().size,
        model.len() as u64,
        "{what}: size"
    );
    let got = fx.vol.read(h, 0, model.len() + 50).await.unwrap();
    assert!(got == model, "{what}: content differs");
    fx.vol.close(h).unwrap();
}

/// Random operations on one file against a `Vec<u8>` model.
async fn model_run(seed: u64, part_size: u64, key: Option<MasterKey>) {
    let mut fx = match key {
        Some(k) => Fx::encrypted(part_size, 1 << 20, k),
        None => Fx::new(part_size, 1 << 20),
    };
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let mut model: Vec<u8> = Vec::new();
    let mut h = fx.vol.create("/f").unwrap();
    for step in 0..60 {
        let what = format!("seed {seed} part {part_size} step {step}");
        match rng.below(10) {
            0..=4 => {
                let offset = rng.below(model.len() as u64 + 300) as usize;
                let len = 1 + rng.below(700) as usize;
                let data: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
                fx.vol.write(h, offset as u64, &data).await.unwrap();
                apply_write(&mut model, offset, &data);
            }
            5 | 6 => {
                let len = rng.below(model.len() as u64 + 400) as usize;
                fx.vol.truncate(h, len as u64).await.unwrap();
                model.resize(len, 0);
            }
            7 => {
                fx.vol.flush(h).unwrap();
                fx.upload_all().await;
                if rng.below(2) == 0 {
                    // forget the clean cache: every later read comes from the remote
                    fx.vol.close(h).unwrap();
                    fx.reopen_with_cold_cache();
                    h = fx.vol.open_file("/f").unwrap();
                }
            }
            8 => {
                // a restart with unconfirmed data on disk
                fx.vol.flush(h).unwrap();
                fx.vol.close(h).unwrap();
                fx.reopen();
                h = fx.vol.open_file("/f").unwrap();
            }
            _ => {
                let got = fx.vol.read(h, 0, model.len() + 50).await.unwrap();
                assert!(got == model, "{what}: content differs");
            }
        }
        let got = fx.vol.read(h, 0, model.len() + 50).await.unwrap();
        assert!(got == model, "{what}: content differs after the step");
        assert_eq!(
            fx.vol.fstat(h).unwrap().size,
            model.len() as u64,
            "{what}: size"
        );
    }
    fx.vol.flush(h).unwrap();
    fx.upload_all().await;
    fx.vol.close(h).unwrap();
    fx.reopen_with_cold_cache();
    check(&fx, "/f", &model, &format!("seed {seed} final cold read")).await;
}

#[tokio::test]
async fn random_edits_match_a_plain_model_plaintext() {
    for seed in 1..=12 {
        model_run(seed, [300, 1024, 700][seed as usize % 3], None).await;
    }
}

#[tokio::test]
async fn random_edits_match_a_plain_model_encrypted() {
    for seed in 100..=105 {
        let key = new_key();
        model_run(seed, [512, 1000][seed as usize % 2], Some(key)).await;
    }
}

#[tokio::test]
async fn a_small_edit_of_a_large_remote_file_fetches_and_uploads_one_part() {
    let mut fx = Fx::new(1024, 1 << 20);
    let data = pattern(16 * 1024);
    let h = fx.put_file("/big", &data).await;
    fx.upload_all().await;
    fx.vol.close(h).unwrap();
    fx.reopen_with_cold_cache();
    assert_eq!(fx.storage.part_count(), 16);
    let (gets, puts, get_bytes) = (
        fx.storage.calls(Op::Get),
        fx.storage.calls(Op::Put),
        fx.storage.get_bytes(),
    );
    let h = fx.vol.open_file("/big").unwrap();
    fx.vol.write(h, 5000, b"EDITED").await.unwrap();
    assert!(
        fx.storage.get_bytes() - get_bytes <= 256,
        "the edit needed one 256-byte block, not the file: {}",
        fx.storage.get_bytes() - get_bytes
    );
    assert!(fx.storage.calls(Op::Get) > gets);
    fx.vol.flush(h).unwrap();
    fx.upload_all().await;
    assert_eq!(
        fx.storage.calls(Op::Put) - puts,
        1,
        "only the touched part is uploaded"
    );
    assert!(
        fx.storage.get_bytes() - get_bytes <= 1024,
        "at most the touched part came down: {}",
        fx.storage.get_bytes() - get_bytes
    );
    assert_eq!(fx.vol.stats().unwrap().queue.obsolete_parts, 16);
    assert_eq!(
        fx.vol.process_deletions(100).await.unwrap(),
        1,
        "only the replaced part leaves the remote; the 15 shared ones stay referenced"
    );
    assert_eq!(fx.storage.part_count(), 16);
    fx.vol.close(h).unwrap();
    fx.reopen_with_cold_cache();
    let mut want = data;
    want[5000..5006].copy_from_slice(b"EDITED");
    check(&fx, "/big", &want, "after the edit").await;
}

#[tokio::test]
async fn a_reused_encrypted_part_still_opens_after_the_file_was_republished() {
    let key = new_key();
    let mut fx = Fx::encrypted(1000, 1 << 20, key);
    let data = pattern(5000);
    let h = fx.put_file("/e", &data).await;
    fx.upload_all().await;
    fx.vol.write(h, 10, b"x").await.unwrap(); // version 2 reuses parts 1..=4 of version 1
    fx.vol.flush(h).unwrap();
    fx.upload_all().await;
    fx.vol.write(h, 4990, b"y").await.unwrap(); // version 3 reuses parts sealed under version 1
    fx.vol.flush(h).unwrap();
    fx.upload_all().await;
    fx.vol.process_deletions(100).await.unwrap();
    let mut want = data;
    want[10] = b'x';
    want[4990] = b'y';
    fx.vol.close(h).unwrap();
    fx.reopen_with_cold_cache();
    check(&fx, "/e", &want, "encrypted reuse").await;
}
