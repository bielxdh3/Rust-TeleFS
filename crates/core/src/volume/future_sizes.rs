//! The futures of the write, spill, bundle, compact and upload paths stay small enough for the
//! stacks they are polled on. A future holds by value what it awaits, and a debug build keeps
//! another copy of it in every frame it passes through, so one large leaf is paid many times over.

use super::*;
use crate::storage::MemoryStorage;

/// The size at which Tokio stops moving a future around and boxes it (its release
/// `BOX_FUTURE_THRESHOLD`). The bridge's threads have 2 MiB of stack, the phone's own about 1 MiB.
const LIMIT: usize = 16 * 1024;

/// The size of the future `make` would return. Nothing is built or run.
fn size<F>(_make: impl FnOnce() -> F) -> usize {
    size_of::<F>()
}

#[test]
fn the_write_and_upload_futures_stay_small() {
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(MemoryStorage::new());
    let v = Volume::open(dir.path(), storage, VolumeConfig::default()).unwrap();
    let node = v.stat_id(ROOT_ID).unwrap();
    let h = v.create_in(ROOT_ID, "a").unwrap();
    let id = UploadId::new_random().unwrap();
    let remote = RemoteRef(String::new());
    let token = CancellationToken::new();
    let options = ImportOptions::default();
    let path = dir.path();
    let data: &[u8] = b"";

    #[rustfmt::skip]
    let sizes = [
        ("read_cancellable", size(|| v.read_cancellable(h, 0, 1, &token))),
        ("write", size(|| v.write(h, 0, data))),
        ("write_cancellable", size(|| v.write_cancellable(h, 0, data, &token))),
        ("truncate", size(|| v.truncate(h, 0))),
        ("truncate_cancellable", size(|| v.truncate_cancellable(h, 0, &token))),
        ("truncate_node", size(|| v.truncate_node(1, 0, false, &token, None))),
        ("fetch_blocks", size(|| v.fetch_blocks(1, &[], 0))),
        ("fetch_blocks_until", size(|| v.fetch_blocks_until(1, &[], 0, &token))),
        ("start_ready_parts", size(|| v.start_ready_parts(h, 0, 0))),
        ("spill_some", size(|| v.spill_some(1, &[]))),
        ("spill_some_locked", size(|| v.spill_some_locked(1, &[], Arc::new(token.clone()), &token))),
        ("spill_part", size(|| v.spill_part(1, node.clone(), 0, 0, id, Arc::new(token.clone())))),
        ("stop_part_uploads", size(|| v.stop_part_uploads(Duration::ZERO))),
        ("put_part_once", size(|| v.put_part_once(None, id, 0, data, false))),
        ("send_part", size(|| v.send_part(None, id, 0, data))),
        ("confirm_part", size(|| v.confirm_part(&remote, 0, 0, data))),
        ("upload", size(|| v.upload(1, &token))),
        ("upload_claimed", size(|| v.upload_claimed(1, &token))),
        ("process_next", size(|| v.process_next())),
        ("run_uploads", size(|| v.run_uploads(1))),
        ("run_uploads_cancellable", size(|| v.run_uploads_cancellable(1, &token))),
        ("process_batch", size(|| v.process_batch(&token))),
        ("upload_bundle", size(|| v.upload_bundle(1, &token, None))),
        ("settle_bundles", size(|| v.settle_bundles())),
        ("compact_when_idle", size(|| v.compact_when_idle())),
        ("import_file", size(|| v.import_file(path, "a", &options))),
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
