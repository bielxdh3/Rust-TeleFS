//! Sequential reads fetch the next chunk before it is asked for; seeks do not.

use std::sync::Arc;
use std::time::{Duration, Instant};
use telefs_android_bridge::error::ErrorCode;
use telefs_android_bridge::facade::{Drive, MAX_READ, OpenFile};
use telefs_android_bridge::runtime::Cancellation;
use telefs_core::catalog::ROOT_ID;
use telefs_core::storage::{MemoryStorage, Op, RemoteStorage};
use telefs_core::volume::{DeviceResourceProfile, RemoteViewFile, Volume, VolumeConfig};

const CHUNK: u64 = MAX_READ as u64;
const HALF: u32 = MAX_READ / 2;

struct Fx {
    _dir: tempfile::TempDir,
    storage: Arc<MemoryStorage>,
    file: Arc<OpenFile<MemoryStorage>>,
    data: Vec<u8>,
}

/// An uploaded file of three chunks, opened with nothing of it cached.
async fn fx() -> Fx {
    let config = VolumeConfig {
        disk_free_reserve_percent: 0,
        ..VolumeConfig::default()
    };
    fx_with(3, config).await
}

async fn fx_with(chunks: u64, config: VolumeConfig) -> Fx {
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(MemoryStorage::new());
    let data: Vec<u8> = (0..chunks * CHUNK).map(|i| (i % 251) as u8).collect();

    let volume = Volume::open(dir.path(), storage.clone(), config.clone()).unwrap();
    let handle = volume.create("/f").unwrap();
    volume.write(handle, 0, &data).await.unwrap();
    volume.close(handle).unwrap();
    volume.run_uploads(1).await.unwrap();
    drop(volume);
    for entry in std::fs::read_dir(dir.path().join("cache")).unwrap() {
        std::fs::remove_file(entry.unwrap().path()).unwrap();
    }

    let volume = Volume::open(dir.path(), storage.clone(), config).unwrap();
    let drive = Drive::new(volume);
    let id = drive.list_children(ROOT_ID, 0, 1).unwrap()[0].id;
    Fx {
        _dir: dir,
        file: Arc::new(drive.open(id).unwrap()),
        storage,
        data,
    }
}

async fn read(fx: &Fx, offset: u64) {
    let got = fx
        .file
        .read_at(offset, HALF, &Cancellation::new())
        .await
        .unwrap();
    let from = offset as usize;
    assert!(got == fx.data[from..from + HALF as usize], "at {offset}");
}

async fn wait_for_gets(fx: &Fx, gets: u64) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while fx.storage.calls(Op::Get) < gets {
        assert!(Instant::now() < deadline, "no read-ahead within 20 s");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// Time for a request that must not happen to show up.
async fn settle() {
    tokio::time::sleep(Duration::from_millis(200)).await;
}

#[tokio::test]
async fn a_sequential_read_fetches_the_next_chunk_ahead() {
    let fx = fx().await;
    read(&fx, 0).await;
    settle().await;
    assert_eq!(fx.storage.calls(Op::Get), 1, "nothing is sequential yet");

    read(&fx, u64::from(HALF)).await;
    wait_for_gets(&fx, 2).await;
    settle().await;

    // Served from what came ahead: the only new request is for the chunk after it.
    read(&fx, CHUNK).await;
    wait_for_gets(&fx, 3).await;
    settle().await;
    assert_eq!(
        fx.storage.calls(Op::Get),
        3,
        "no chunk was downloaded twice"
    );
}

/// A file read in order keeps several chunks on their way: with one, a download waits out a round
/// trip for every MiB.
#[tokio::test]
async fn a_long_sequential_read_keeps_three_chunks_ahead() {
    let mut config = VolumeConfig::default();
    DeviceResourceProfile::from_snapshot(8 << 30, 64 << 30).apply_to(&mut config);
    config.memory_staging = false;
    config.disk_free_reserve_percent = 0;
    let fx = fx_with(8, config).await;

    for chunk in 0..4 {
        read_chunk(&fx, chunk).await;
    }
    // The four read, and three more on their way.
    wait_for_gets(&fx, 7).await;
    settle().await;
    assert_eq!(fx.storage.calls(Op::Get), 7, "no further than that");

    for chunk in 4..8 {
        read_chunk(&fx, chunk).await;
    }
    settle().await;
    assert_eq!(
        fx.storage.calls(Op::Get),
        8,
        "no chunk was downloaded twice"
    );
    fx.file.close().unwrap();
}

async fn read_chunk(fx: &Fx, chunk: u64) {
    let got = fx
        .file
        .read_at(chunk * CHUNK, MAX_READ, &Cancellation::new())
        .await
        .unwrap();
    let from = (chunk * CHUNK) as usize;
    assert!(got == fx.data[from..from + CHUNK as usize], "chunk {chunk}");
}

#[tokio::test]
async fn a_seek_fetches_only_what_it_asks_for() {
    let fx = fx().await;
    read(&fx, 0).await;
    read(&fx, 2 * CHUNK).await;
    settle().await;
    assert_eq!(fx.storage.calls(Op::Get), 2);
}

#[tokio::test]
async fn a_read_reaching_a_chunk_on_its_way_waits_for_it() {
    let fx = fx().await;
    read(&fx, 0).await;
    fx.storage.hold_each(Op::Get);
    read(&fx, u64::from(HALF)).await;
    wait_for_gets(&fx, 2).await;

    // Waiting can be cancelled, and leaves the download running.
    let cancel = Cancellation::new();
    let file = fx.file.clone();
    let token = cancel.clone();
    let waiting = tokio::spawn(async move { file.read_at(CHUNK, HALF, &token).await });
    settle().await;
    assert_eq!(fx.storage.calls(Op::Get), 2, "not downloaded twice");
    cancel.cancel();
    match waiting.await.unwrap() {
        Err(error) => assert_eq!(error.code, ErrorCode::Cancelled),
        Ok(_) => panic!("expected the read to be cancelled"),
    }

    fx.storage.let_through(Op::Get, 1);
    read(&fx, CHUNK).await;
    wait_for_gets(&fx, 3).await;
    fx.file.close().unwrap();
}

/// Three reads in order with no read-ahead: only the `gets` downloads the reads themselves need.
async fn assert_downloads_only_what_is_read(fx: &Fx, gets: u64) {
    let before = fx.storage.calls(Op::Get);
    for offset in [0, u64::from(HALF), CHUNK] {
        read(fx, offset).await;
        settle().await;
    }
    assert_eq!(fx.storage.calls(Op::Get) - before, gets);
}

#[tokio::test]
async fn a_dirty_file_is_not_read_ahead() {
    let fx = fx().await;
    fx.file
        .write_at(3 * CHUNK - 1, vec![0], &Cancellation::new())
        .await
        .unwrap();
    assert_downloads_only_what_is_read(&fx, 3).await;
    fx.file.close().unwrap();
}

#[tokio::test]
async fn a_remote_view_is_not_read_ahead() {
    let mut fx = fx().await;
    let dir = tempfile::tempdir().unwrap();
    let remote = fx
        .storage
        .put_part(3 * CHUNK, std::io::Cursor::new(fx.data.clone()))
        .await
        .unwrap();
    let volume = Volume::open(dir.path(), fx.storage.clone(), VolumeConfig::default()).unwrap();
    let file = RemoteViewFile {
        path: "f".into(),
        size: 3 * CHUNK,
        remote,
    };
    volume
        .replace_readonly_remote_tree("/Channels/view", &[], &[file])
        .unwrap();
    let id = volume.stat("/Channels/view/f").unwrap().id;
    fx.file = Arc::new(Drive::new(volume).open(id).unwrap());
    // the first two reads share a block, which the read cache keeps
    assert_downloads_only_what_is_read(&fx, 2).await;
}

#[tokio::test]
async fn an_empty_read_at_the_largest_offset_is_answered() {
    let fx = fx().await;
    // The second one follows the first, so it is taken for a sequential read.
    for _ in 0..2 {
        let got = fx.file.read_at(u64::MAX, 0, &Cancellation::new()).await;
        assert!(got.unwrap().is_empty());
    }
}
