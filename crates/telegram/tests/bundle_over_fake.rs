//! Bundled small files through the real adapter: what shares a document follows the channel
//! routes, and members read back through ranged downloads.

use std::collections::BTreeMap;
use std::sync::Arc;
use telefs_core::volume::{Volume, VolumeConfig};
use telefs_telegram::storage::{StorageConfig, TelegramStorage};
use telefs_telegram::testing::FakeTransport;
use telefs_telegram::transport::ChannelRoute;
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn root_files_share_a_document_and_a_routed_folder_gets_its_own() {
    let dir = tempfile::tempdir().unwrap();
    let t = Arc::new(FakeTransport::new());
    let main = t.seed_channel("vol", "telefs-volume:1:abc").channel;
    let other = t.seed_channel("photos", "telefs-volume:1:abc").channel;
    let storage = Arc::new(TelegramStorage::new(
        t.clone(),
        main,
        StorageConfig::default(),
        CancellationToken::new(),
    ));
    storage.configure_routes(
        &BTreeMap::from([(
            "photos".to_owned(),
            ChannelRoute {
                dialog_id: 1,
                channel: other,
                node_id: None,
            },
        )]),
        &[],
    );
    let volume = Volume::open(&dir.path().join("vol"), storage, VolumeConfig::default()).unwrap();
    volume.set_bundle_limit(1 << 20);
    volume.mkdir("/photos").unwrap();
    let files: Vec<(String, u8)> = (0..5)
        .map(|i| (format!("/root-{i}"), i))
        .chain((0..5).map(|i| (format!("/photos/{i}"), 10 + i)))
        .collect();
    for (path, byte) in &files {
        let h = volume.create(path).unwrap();
        volume.write(h, 0, &[*byte; 700]).await.unwrap();
        volume.close(h).unwrap();
    }

    volume.run_uploads(1).await.unwrap();

    assert_eq!(t.message_ids(main.id).len(), 1);
    assert_eq!(t.message_ids(other.id).len(), 1);
    volume.clear_read_cache().unwrap();
    for (path, byte) in &files {
        let h = volume.open_file(path).unwrap();
        assert_eq!(
            volume.read(h, 0, 700).await.unwrap(),
            [*byte; 700],
            "{path}"
        );
    }
}
