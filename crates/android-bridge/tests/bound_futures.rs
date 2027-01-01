//! What one call holds, over the Telegram storage with the fake transport: these futures are
//! built and polled on threads with small stacks. The name sorts before `cancel.rs`, so that a
//! run shows the sizes before a test that would overflow ends it.

use std::fs::File;
use std::sync::Arc;
use telefs_android_bridge::facade::Drive;
use telefs_android_bridge::runtime::Cancellation;
use telefs_core::storage::{RemoteRef, RemoteStorage, UploadId};
use telefs_core::volume::{Volume, VolumeConfig};
use telefs_telegram::storage::{StorageConfig, TelegramStorage};
use telefs_telegram::testing::FakeTransport;
use tokio_util::sync::CancellationToken;

/// As in the core's `future_sizes`: the size at which Tokio stops moving a future around and boxes
/// it (its release `BOX_FUTURE_THRESHOLD`).
const LIMIT: usize = 16 * 1024;

/// The size of the future `make` would return. Nothing is built or run.
fn size<F>(_make: impl FnOnce() -> F) -> usize {
    size_of::<F>()
}

#[test]
fn the_calls_over_telegram_stay_small() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeTransport::new());
    let channel = fake.seed_channel("vol", "telefs-volume:1:sizes").channel;
    let storage = Arc::new(TelegramStorage::new(
        fake,
        channel,
        StorageConfig::default(),
        CancellationToken::new(),
    ));
    let volume = Volume::open(dir.path(), storage.clone(), VolumeConfig::default()).unwrap();
    let drive = Drive::new(volume.clone());
    let open = drive
        .create_file(telefs_core::catalog::ROOT_ID, "a")
        .unwrap();
    let handle = volume
        .create_in(telefs_core::catalog::ROOT_ID, "b")
        .unwrap();
    let id = UploadId::new_random().unwrap();
    let remote = RemoteRef(String::new());
    let cancel = Cancellation::new();
    let token = CancellationToken::new();
    let path = dir.path();
    let data: &[u8] = b"";

    #[rustfmt::skip]
    let sizes = [
        ("put_part_with_id_to", size(|| storage.put_part_with_id_to(None, id, 0, data))),
        ("get_range", size(|| storage.get_range(&remote, 0, 0))),
        ("settle_part_upload", size(|| storage.settle_part_upload(id))),
        ("Volume::write_cancellable", size(|| volume.write_cancellable(handle, 0, data, &token))),
        ("Volume::truncate_cancellable", size(|| volume.truncate_cancellable(handle, 0, &token))),
        ("Volume::read_cancellable", size(|| volume.read_cancellable(handle, 0, 1, &token))),
        ("Volume::run_uploads_cancellable", size(|| volume.run_uploads_cancellable(1, &token))),
        ("OpenFile::read_at", size(|| open.read_at(0, 1, &cancel))),
        ("OpenFile::write_at", size(|| open.write_at(0, Vec::new(), &cancel))),
        ("OpenFile::truncate", size(|| open.truncate(0, &cancel))),
        ("Drive::run_uploads", size(|| drive.run_uploads(|| true, &cancel))),
        ("Drive::stop_uploads", size(|| drive.stop_uploads())),
        ("Drive::import_file", size(|| {
            let progress = Arc::new(|_: u64, _: u64| {});
            drive.import_file(File::open(path).unwrap(), 1, "a", progress, &cancel)
        })),
    ];

    for (name, bytes) in sizes {
        println!("{bytes:>8} {name}");
    }
    let large: Vec<_> = sizes.iter().filter(|(_, bytes)| *bytes > LIMIT).collect();
    assert!(
        large.is_empty(),
        "futures over {LIMIT} bytes: {large:?}; all of them: {sizes:?}"
    );
}
