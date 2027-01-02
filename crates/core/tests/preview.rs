//! Thumbnail and icon cache: preloading fetches only what Explorer needs, within its limit.

mod common;

use common::{Fx, config};
use std::path::Path;
use telefs_core::crypto::{KdfParams, MemoryKeyStore, create_key};
use telefs_core::storage::Op;
use tokio_util::sync::CancellationToken;

const BLOCK: u64 = 64 << 10;
const MIB: u64 = 1 << 20;

fn fx(preview_limit: u64) -> Fx {
    let mut cfg = config(4 * MIB, 64 * MIB);
    cfg.block_size = BLOCK;
    cfg.read_cache = false;
    cfg.preview_limit = preview_limit;
    Fx::with_config(cfg)
}

async fn upload(fx: &Fx, path: &str, data: &[u8]) {
    let h = fx.vol.create(path).unwrap();
    fx.vol.write(h, 0, data).await.unwrap();
    fx.vol.close(h).unwrap();
    fx.vol.run_uploads(1).await.unwrap();
}

async fn preload(fx: &Fx) {
    fx.vol
        .preload_previews(&CancellationToken::new())
        .await
        .unwrap();
}

async fn read(fx: &Fx, path: &str, offset: u64, len: u64) -> Vec<u8> {
    let h = fx.vol.open_file(path).unwrap();
    let data = fx.vol.read(h, offset, len as usize).await.unwrap();
    fx.vol.close(h).unwrap();
    data
}

fn bytes(len: u64, salt: u8) -> Vec<u8> {
    (0..len)
        .map(|i| (i / 251) as u8 ^ (i as u8) ^ salt)
        .collect()
}

fn disk_use(dir: &Path) -> u64 {
    std::fs::read_dir(dir).map_or(0, |d| d.map(|e| e.unwrap().metadata().unwrap().len()).sum())
}

fn previews(fx: &Fx) -> std::path::PathBuf {
    fx.dir.path().join("vol").join("cache").join("previews")
}

#[tokio::test]
async fn only_the_start_of_media_is_fetched_and_then_served_locally() {
    let mut fx = fx(64 * MIB);
    let photo = bytes(3 * MIB, 1);
    upload(&fx, "/photo.JPG", &photo).await;
    upload(&fx, "/archive.zip", &bytes(2 * MIB, 2)).await;
    preload(&fx).await;
    assert_eq!(fx.storage.get_bytes(), MIB);
    let gets = fx.storage.calls(Op::Get);
    preload(&fx).await;
    fx.reopen();
    assert_eq!(read(&fx, "/photo.JPG", 0, MIB).await, photo[..MIB as usize]);
    assert_eq!(
        fx.storage.calls(Op::Get),
        gets,
        "the head survives a remount and is not downloaded again"
    );
}

#[tokio::test]
async fn the_cache_stays_within_its_limit_and_off_means_nothing() {
    let limit = 20 * BLOCK;
    let fx_small = fx(limit);
    for i in 0..3 {
        upload(&fx_small, &format!("/{i}.mp4"), &bytes(2 * MIB, i)).await;
    }
    preload(&fx_small).await;
    assert_eq!(disk_use(&previews(&fx_small)), limit);
    assert_eq!(fx_small.storage.get_bytes(), limit);
    preload(&fx_small).await;
    assert_eq!(fx_small.storage.get_bytes(), limit, "no churn");
    // a deleted file frees its room
    for i in 0..3 {
        fx_small.vol.delete(&format!("/{i}.mp4")).unwrap();
    }
    preload(&fx_small).await;
    assert_eq!(disk_use(&previews(&fx_small)), 0);

    let off = fx(0);
    upload(&off, "/a.png", &bytes(MIB, 9)).await;
    preload(&off).await;
    assert_eq!(off.storage.calls(Op::Get), 0);
    assert!(!previews(&off).exists());
}

#[tokio::test]
async fn preloading_waits_for_pending_uploads() {
    let fx = fx(64 * MIB);
    upload(&fx, "/a.png", &bytes(MIB, 3)).await;
    let h = fx.vol.create("/pending.bin").unwrap();
    fx.vol.write(h, 0, b"x").await.unwrap();
    fx.vol.close(h).unwrap();
    preload(&fx).await;
    assert_eq!(fx.storage.calls(Op::Get), 0);
}

/// A program with a large code section and, after it, an icon and a group icon resource.
fn program() -> Vec<u8> {
    const RSRC_RAW: usize = 32 * BLOCK as usize;
    const RSRC_RVA: u32 = 0x10_0000;
    let mut f = bytes(48 * BLOCK, 5);
    let put16 = |f: &mut [u8], at: usize, v: u16| f[at..at + 2].copy_from_slice(&v.to_le_bytes());
    let put32 = |f: &mut [u8], at: usize, v: u32| f[at..at + 4].copy_from_slice(&v.to_le_bytes());
    f[..1024].fill(0);
    f[RSRC_RAW..RSRC_RAW + 1024].fill(0);
    f[..2].copy_from_slice(b"MZ");
    put32(&mut f, 0x3c, 128);
    f[128..132].copy_from_slice(b"PE\0\0");
    put16(&mut f, 128 + 6, 1); // one section
    put16(&mut f, 128 + 20, 240); // optional header size
    let opt = 128 + 24;
    put16(&mut f, opt, 0x20b);
    put32(&mut f, opt + 112 + 16, RSRC_RVA);
    let section = opt + 240;
    put32(&mut f, section + 8, 16 * BLOCK as u32);
    put32(&mut f, section + 12, RSRC_RVA);
    put32(&mut f, section + 16, 16 * BLOCK as u32);
    put32(&mut f, section + 20, RSRC_RAW as u32);
    // root: types 3 (icon) and 14 (group icon), each with one id and one language
    put16(&mut f, RSRC_RAW + 14, 2);
    for (n, (kind, data_at)) in [(3u32, 8 * BLOCK as u32), (14, 0x300)].iter().enumerate() {
        let id_dir = 0x40 + n * 0x80;
        let lang_dir = id_dir + 0x20;
        let entry = id_dir + 0x40;
        put32(&mut f, RSRC_RAW + 16 + n * 8, *kind);
        put32(&mut f, RSRC_RAW + 20 + n * 8, 0x8000_0000 | id_dir as u32);
        put16(&mut f, RSRC_RAW + id_dir + 14, 1);
        put32(
            &mut f,
            RSRC_RAW + id_dir + 20,
            0x8000_0000 | lang_dir as u32,
        );
        put16(&mut f, RSRC_RAW + lang_dir + 14, 1);
        put32(&mut f, RSRC_RAW + lang_dir + 20, entry as u32);
        put32(&mut f, RSRC_RAW + entry, RSRC_RVA + data_at);
        put32(&mut f, RSRC_RAW + entry + 4, 100);
    }
    f
}

#[tokio::test]
async fn a_program_downloads_only_its_headers_and_icon() {
    let fx = fx(64 * MIB);
    let exe = program();
    upload(&fx, "/setup.exe", &exe).await;
    upload(&fx, "/broken.exe", &bytes(BLOCK, 7)).await;
    preload(&fx).await;
    // headers, resource directory, icon data; plus the one block of the broken program
    assert_eq!(fx.storage.get_bytes(), 4 * BLOCK);
    let gets = fx.storage.calls(Op::Get);
    let icon = 40 * BLOCK;
    assert_eq!(
        read(&fx, "/setup.exe", icon, 100).await,
        exe[icon as usize..][..100]
    );
    assert_eq!(fx.storage.calls(Op::Get), gets);
}

#[tokio::test]
async fn encrypted_previews_are_served_locally() {
    let mut fx = fx(64 * MIB);
    let cheap = KdfParams {
        memory_kib: 8,
        iterations: 1,
        parallelism: 1,
    };
    fx.key = Some(create_key(&MemoryKeyStore::new(), "password1", cheap).unwrap());
    fx.reopen();
    let photo = bytes(2 * MIB, 4);
    upload(&fx, "/photo.jpg", &photo).await;
    preload(&fx).await;
    let gets = fx.storage.calls(Op::Get);
    assert!(gets > 0);
    fx.reopen();
    assert_eq!(
        read(&fx, "/photo.jpg", 0, BLOCK).await,
        photo[..BLOCK as usize]
    );
    assert_eq!(fx.storage.calls(Op::Get), gets);
}
