use super::*;
use crate::storage::StorageConfig;
use crate::testing::FakeTransport;
use telefs_core::crypto::{KdfParams, MemoryKeyStore, create_key};

fn key() -> MasterKey {
    create_key(
        &MemoryKeyStore::new(),
        "pw",
        KdfParams {
            memory_kib: 8,
            iterations: 1,
            parallelism: 1,
        },
    )
    .unwrap()
}

fn catalog(rows: usize) -> Vec<u8> {
    // a real SQLite file with the one table verify_catalog needs, plus bulk to compress
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("c.db");
    let c = rusqlite::Connection::open(&p).unwrap();
    c.execute_batch("CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY, applied_at INTEGER); INSERT INTO schema_migrations VALUES (4, 0); CREATE TABLE t(x TEXT);").unwrap();
    c.execute(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < ?1)
         INSERT INTO t SELECT 'row number ' || i || ' of the catalog' FROM n",
        [rows as i64],
    )
    .unwrap();
    drop(c);
    std::fs::read(p).unwrap()
}

fn store(key: Option<MasterKey>) -> (Arc<FakeTransport>, SnapshotStore<FakeTransport>, i64) {
    let t = Arc::new(FakeTransport::new());
    let ch = t.seed_channel("vol", "telefs-volume:1:abc").channel;
    let storage = TelegramStorage::new(
        t.clone(),
        ch,
        StorageConfig::default(),
        CancellationToken::new(),
    );
    (t, SnapshotStore::new(storage, key), ch.id)
}

#[test]
fn encode_decode_roundtrip_compresses_and_validates_the_header() {
    let plain = catalog(2000);
    let doc = encode(&plain, None).unwrap();
    assert_eq!(&doc[..4], b"TFSS");
    assert_eq!((doc[4], doc[5]), (1, 0));
    assert!(
        doc.len() < plain.len() / 2,
        "{} vs {}",
        doc.len(),
        plain.len()
    );
    assert_eq!(decode(&doc, None).unwrap(), plain);
    assert_eq!(
        decode(&doc, Some(&key())).unwrap(),
        plain,
        "a key is irrelevant for plain snapshots"
    );
}

#[test]
fn encrypted_snapshots_hide_content_and_need_the_right_key() {
    let plain = catalog(100);
    let k = key();
    let doc = encode(&plain, Some(&k)).unwrap();
    assert_eq!(doc[5], 1);
    assert!(!doc.windows(10).any(|w| w == b"row number"));
    assert_eq!(decode(&doc, Some(&k)).unwrap(), plain);
    assert!(matches!(
        decode(&doc, None),
        Err(SnapshotError::KeyRequired)
    ));
    assert!(matches!(
        decode(&doc, Some(&key())),
        Err(SnapshotError::Decrypt)
    ));
    // the header is authenticated: flipping the "plain length" or hash fails decryption
    let mut tampered = doc.clone();
    tampered[9] ^= 1;
    assert!(matches!(
        decode(&tampered, Some(&k)),
        Err(SnapshotError::Decrypt)
    ));
}

#[test]
fn any_damage_is_detected() {
    let plain = catalog(300);
    let doc = encode(&plain, None).unwrap();
    for i in (0..doc.len()).step_by(7).chain([doc.len() - 1]) {
        let mut bad = doc.clone();
        bad[i] ^= 0x01;
        assert!(decode(&bad, None).is_err(), "byte {i} went unnoticed");
    }
    assert!(matches!(
        decode(&doc[..doc.len() / 2], None),
        Err(SnapshotError::Corrupt(_))
    ));
    assert!(matches!(
        decode(&doc[..20], None),
        Err(SnapshotError::BadFormat)
    ));
    assert!(matches!(decode(b"", None), Err(SnapshotError::BadFormat)));
    let mut future = doc.clone();
    future[4] = 2;
    assert!(matches!(
        decode(&future, None),
        Err(SnapshotError::UnsupportedVersion(2))
    ));
}

#[tokio::test]
async fn publish_and_restore_roundtrip_with_a_pinned_head() {
    let (t, s, ch) = store(None);
    assert!(s.latest().await.unwrap().is_none());
    assert!(matches!(s.restore().await, Err(SnapshotError::NoSnapshot)));
    let plain = catalog(500);
    let head = s.publish(&plain).await.unwrap();
    assert_eq!(
        (head.seq, head.prev.is_none(), head.encrypted),
        (1, true, false)
    );
    let (head_id, latest) = s.latest().await.unwrap().unwrap();
    assert_eq!(latest, head);
    assert!(
        t.message_text(ch, head_id)
            .unwrap()
            .starts_with("telefs:1 head ")
    );
    assert_eq!(s.restore().await.unwrap(), plain);
}

#[tokio::test]
async fn only_the_last_two_generations_are_kept() {
    let (t, s, ch) = store(None);
    for i in 1..=4u64 {
        let h = s.publish(&catalog(10 + i as usize)).await.unwrap();
        assert_eq!(h.seq, i);
    }
    assert_eq!(t.message_ids(ch).len(), 4, "two snapshots plus two heads");
    assert_eq!(s.restore().await.unwrap(), catalog(14));
}

#[tokio::test]
async fn a_damaged_latest_snapshot_falls_back_to_the_previous_one() {
    let (t, s, ch) = store(None);
    let first = catalog(20);
    s.publish(&first).await.unwrap();
    let h2 = s.publish(&catalog(30)).await.unwrap();
    let doc_id = t
        .get_message(ChannelRef_of(ch), h2.snapshot.msg)
        .await
        .unwrap()
        .unwrap()
        .doc
        .unwrap()
        .id;
    t.corrupt_document(doc_id, 60);
    assert_eq!(s.restore().await.unwrap(), first, "previous generation");
    // both damaged: the error is reported
    let h1_doc = t
        .get_message(ChannelRef_of(ch), h2.prev.as_ref().unwrap().1.msg)
        .await
        .unwrap()
        .unwrap()
        .doc
        .unwrap()
        .id;
    t.corrupt_document(h1_doc, 60);
    assert!(matches!(s.restore().await, Err(SnapshotError::Corrupt(_))));
}

#[tokio::test]
async fn route_metadata_tracks_the_restored_snapshot_and_its_fallback() {
    use crate::transport::ChannelRoute;
    use std::collections::BTreeMap;

    let (t, s, ch) = store(None);
    let archive = t.seed_channel("Archive", "user-owned").channel;
    let first = catalog(20);
    let mut first_routes = BTreeMap::new();
    first_routes.insert(
        "Archive".into(),
        ChannelRoute {
            dialog_id: archive.id,
            channel: archive,
        },
    );
    let first_routing = RemoteRouting {
        folder_channels: first_routes,
        known_channels: vec![archive],
    };
    s.publish_with_routing(&first, first_routing.clone())
        .await
        .unwrap();

    let mut second_routes = BTreeMap::new();
    second_routes.insert(
        "Other".into(),
        ChannelRoute {
            dialog_id: archive.id,
            channel: archive,
        },
    );
    s.publish_with_routing(
        &catalog(30),
        RemoteRouting {
            folder_channels: second_routes,
            known_channels: vec![archive],
        },
    )
    .await
    .unwrap();

    let (_, head) = s.latest().await.unwrap().unwrap();
    let snapshot_doc = t
        .get_message(ChannelRef_of(ch), head.snapshot.msg)
        .await
        .unwrap()
        .unwrap()
        .doc
        .unwrap();
    t.corrupt_document(snapshot_doc.id, 60);

    let (restored, routing) = s.restore_with_routing().await.unwrap();
    assert_eq!(restored, first);
    assert_eq!(routing, first_routing);
}

#[tokio::test]
async fn a_legacy_fallback_keeps_its_routes_when_a_new_encrypted_snapshot_is_damaged() {
    use crate::transport::ChannelRoute;
    use std::collections::BTreeMap;

    let k = key();
    let (transport, store, primary_id) = store(Some(k.clone()));
    let archive = transport
        .seed_channel("Legacy archive", "user-owned")
        .channel;
    let legacy_catalog = catalog(20);
    let legacy_document = encode(&legacy_catalog, Some(&k)).unwrap();
    let (legacy_snapshot, hash) = store
        .storage
        .put_tagged(
            "snapshot",
            legacy_document.len() as u64,
            &legacy_document[..],
        )
        .await
        .unwrap();
    let mut legacy_routes = BTreeMap::new();
    legacy_routes.insert(
        "Archive".into(),
        ChannelRoute {
            dialog_id: archive.id,
            channel: archive,
        },
    );
    let legacy_head = Head {
        v: 1,
        seq: 1,
        time: 1,
        snapshot: SnapshotRef {
            msg: legacy_snapshot.id,
            len: legacy_document.len() as u64,
            b3: hex(&hash),
        },
        encrypted: true,
        prev: None,
        routing: RemoteRouting {
            folder_channels: legacy_routes,
            known_channels: vec![archive],
        },
        prev_routing: RemoteRouting::default(),
    };
    let legacy_head_message = transport
        .send_text(
            ChannelRef_of(primary_id),
            &format!(
                "{HEAD_PREFIX}{}",
                serde_json::to_string(&legacy_head).unwrap()
            ),
        )
        .await
        .unwrap();
    transport
        .pin_message(ChannelRef_of(primary_id), legacy_head_message.id)
        .await
        .unwrap();

    let mut current_routes = BTreeMap::new();
    current_routes.insert(
        "Current".into(),
        ChannelRoute {
            dialog_id: archive.id,
            channel: archive,
        },
    );
    let current_routing = RemoteRouting {
        folder_channels: current_routes,
        known_channels: vec![archive],
    };
    let current_head = store
        .publish_with_routing(&catalog(30), current_routing)
        .await
        .unwrap();
    let current_document = transport
        .get_message(ChannelRef_of(primary_id), current_head.snapshot.msg)
        .await
        .unwrap()
        .unwrap()
        .doc
        .unwrap();
    transport.corrupt_document(current_document.id, 60);

    let (restored, restored_routing) = store.restore_with_routing().await.unwrap();
    assert_eq!(restored, legacy_catalog);
    assert_eq!(restored_routing.folder_channels["Archive"].channel, archive);
}

#[tokio::test]
async fn encrypted_folder_routes_are_not_exposed_in_the_plaintext_head() {
    use crate::transport::ChannelRoute;
    use std::collections::BTreeMap;

    let k = key();
    let (transport, store, primary_id) = store(Some(k));
    let archive = transport
        .seed_channel("Private archive", "user-owned")
        .channel;
    let mut folder_channels = BTreeMap::new();
    folder_channels.insert(
        "/Private Archive".into(),
        ChannelRoute {
            dialog_id: archive.id,
            channel: archive,
        },
    );
    let routing = RemoteRouting {
        folder_channels,
        known_channels: vec![archive],
    };

    store
        .publish_with_routing(&catalog(20), routing.clone())
        .await
        .unwrap();
    let mut current_folders = BTreeMap::new();
    current_folders.insert(
        "/Current Private Archive".into(),
        ChannelRoute {
            dialog_id: archive.id,
            channel: archive,
        },
    );
    let current_routing = RemoteRouting {
        folder_channels: current_folders,
        known_channels: vec![archive],
    };
    store
        .publish_with_routing(&catalog(30), current_routing.clone())
        .await
        .unwrap();
    let (head_id, head) = store.latest().await.unwrap().unwrap();
    let plaintext_head = transport.message_text(primary_id, head_id).unwrap();
    assert_eq!(head.routing, RemoteRouting::default());
    assert_eq!(head.prev_routing, RemoteRouting::default());
    assert!(!plaintext_head.contains("Private Archive"));
    assert!(!plaintext_head.contains("Current Private Archive"));
    assert!(!plaintext_head.contains(&archive.access_hash.to_string()));
    let encrypted_document = transport
        .document_bytes(primary_id, head.snapshot.msg)
        .unwrap();
    assert!(
        !encrypted_document
            .windows("Private Archive".len())
            .any(|window| window == b"Private Archive")
    );
    let access_hash_field = format!("\"access_hash\":{}", archive.access_hash);
    assert!(
        !encrypted_document
            .windows(access_hash_field.len())
            .any(|window| window == access_hash_field.as_bytes())
    );

    let keyless_storage = TelegramStorage::new(
        transport.clone(),
        ChannelRef_of(primary_id),
        StorageConfig::default(),
        CancellationToken::new(),
    );
    let keyless = SnapshotStore::new(keyless_storage, None);
    assert!(matches!(
        keyless.restore_with_routing().await,
        Err(SnapshotError::KeyRequired)
    ));
    let (restored, restored_routing) = store.restore_with_routing().await.unwrap();
    assert_eq!(restored, catalog(30));
    assert_eq!(restored_routing, current_routing);
}

#[tokio::test]
async fn snapshot_publication_rejects_oversized_route_history() {
    use crate::transport::{ChannelRef, ChannelRoute};
    use std::collections::BTreeMap;

    let (_transport, store, _) = store(None);
    let routing = RemoteRouting {
        folder_channels: BTreeMap::new(),
        known_channels: (0..=MAX_ROUTING_ENTRIES)
            .map(|index| ChannelRef {
                id: index as i64,
                access_hash: index as i64 + 1,
            })
            .collect(),
    };

    assert!(matches!(
        store.publish_with_routing(&catalog(1), routing).await,
        Err(SnapshotError::RoutingTooLarge)
    ));

    let routing = RemoteRouting {
        folder_channels: (0..=MAX_ROUTING_ENTRIES)
            .map(|index| {
                let id = index as i64 + 1;
                (
                    format!("Archive-{index}"),
                    ChannelRoute {
                        dialog_id: id,
                        channel: ChannelRef {
                            id,
                            access_hash: id * 7,
                        },
                    },
                )
            })
            .collect(),
        known_channels: Vec::new(),
    };
    assert!(matches!(
        store.publish_with_routing(&catalog(1), routing).await,
        Err(SnapshotError::RoutingTooLarge)
    ));
}

#[allow(non_snake_case)]
fn ChannelRef_of(id: i64) -> crate::transport::ChannelRef {
    crate::transport::ChannelRef {
        id,
        access_hash: id * 7,
    }
}

#[tokio::test]
async fn encrypted_publish_and_restore() {
    let k = key();
    let (t, s, ch) = store(Some(k.clone()));
    let plain = catalog(200);
    let head = s.publish(&plain).await.unwrap();
    assert!(head.encrypted);
    let raw = t.document_bytes(ch, head.snapshot.msg).unwrap();
    assert!(!raw.windows(10).any(|w| w == b"row number"));
    assert_eq!(s.restore().await.unwrap(), plain);
    let storage = TelegramStorage::new(
        t.clone(),
        ChannelRef_of(ch),
        StorageConfig::default(),
        CancellationToken::new(),
    );
    let keyless = SnapshotStore::new(storage, None);
    assert!(matches!(
        keyless.restore().await,
        Err(SnapshotError::KeyRequired)
    ));
}

#[tokio::test]
async fn foreign_pinned_messages_are_not_mistaken_for_a_head() {
    let (t, s, ch) = store(None);
    let m = t
        .send_text(ChannelRef_of(ch), "pinned announcement")
        .await
        .unwrap();
    t.pin_message(ChannelRef_of(ch), m.id).await.unwrap();
    assert!(s.latest().await.unwrap().is_none());
    let bogus = t
        .send_text(ChannelRef_of(ch), "telefs:1 head {not json")
        .await
        .unwrap();
    t.pin_message(ChannelRef_of(ch), bogus.id).await.unwrap();
    assert!(s.latest().await.unwrap().is_none());
}

#[tokio::test]
async fn restore_to_opens_the_catalog_read_only_and_cleans_up_on_failure() {
    let (_t, s, _) = store(None);
    s.publish(&catalog(5)).await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("restored.db");
    assert_eq!(s.restore_to(&dest).await.unwrap(), 4);
    assert!(dest.exists());

    let (_t2, s2, _) = store(None);
    s2.publish(b"this is not a database").await.unwrap();
    let bad = dir.path().join("bad.db");
    assert!(matches!(
        s2.restore_to(&bad).await,
        Err(SnapshotError::BadCatalog(_))
    ));
    assert!(!bad.exists(), "a damaged restore leaves nothing behind");
}

#[tokio::test(start_paused = true)]
async fn periodic_snapshots_run_until_cancelled() {
    let (_t, s, _) = store(None);
    let s = Arc::new(s);
    let cancel = CancellationToken::new();
    let results = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (s2, c2, r2) = (s.clone(), cancel.clone(), results.clone());
    let task = tokio::spawn(async move {
        s2.run_periodic(
            Duration::from_secs(600),
            &c2,
            || Ok(catalog(3)),
            move |r| {
                r2.lock()
                    .unwrap()
                    .push(r.map(|h| h.seq).map_err(|e| e.to_string()));
            },
        )
        .await;
    });
    tokio::time::sleep(Duration::from_secs(1850)).await;
    cancel.cancel();
    task.await.unwrap();
    assert_eq!(*results.lock().unwrap(), vec![Ok(1), Ok(2), Ok(3)]);
}

#[tokio::test]
async fn another_pin_does_not_hide_the_snapshot_head() {
    let (t, s, ch) = store(None);
    let plain = catalog(20);
    s.publish(&plain).await.unwrap();
    let stranger = t
        .send_text(ChannelRef_of(ch), "someone pinned this later")
        .await
        .unwrap();
    t.pin_message(ChannelRef_of(ch), stranger.id).await.unwrap();
    assert_eq!(
        s.restore().await.unwrap(),
        plain,
        "restore still finds the head"
    );
    let h = s.publish(&catalog(21)).await.unwrap();
    assert_eq!(h.seq, 2, "the generation chain continues");
    assert!(h.prev.is_some());
}

#[test]
fn decompression_never_exceeds_the_declared_length() {
    let bomb = zstd::encode_all(&vec![0u8; 8 * 1024 * 1024][..], 3).unwrap();
    assert!(matches!(
        decompress_bounded(&bomb, 10),
        Err(SnapshotError::Corrupt(_))
    ));
    assert!(matches!(
        decompress_bounded(&bomb, u64::MAX),
        Err(SnapshotError::Corrupt(_))
    ));
    assert_eq!(
        decompress_bounded(&bomb, 8 * 1024 * 1024).unwrap().len(),
        8 * 1024 * 1024
    );
    // a forged plain document with a lying header is rejected too
    let mut doc = header(10, blake3::hash(&[0u8; 10]).as_bytes(), false).to_vec();
    doc.extend_from_slice(&bomb);
    assert!(matches!(decode(&doc, None), Err(SnapshotError::Corrupt(_))));
}
