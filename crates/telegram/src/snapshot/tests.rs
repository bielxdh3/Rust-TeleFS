use super::*;
use crate::storage::StorageConfig;
use crate::testing::FakeTransport;
use telefs_core::crypto::{KdfParams, MemoryKeyStore, create_key};

fn key() -> MasterKey {
    create_key(
        &MemoryKeyStore::new(),
        "password",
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

async fn legacy_snapshot_ref(
    store: &SnapshotStore<FakeTransport>,
    catalog: &[u8],
    key: &MasterKey,
) -> SnapshotRef {
    let document = encode(catalog, Some(key)).unwrap();
    let (message, b3) = store
        .storage
        .put_tagged("snapshot", document.len() as u64, &document[..])
        .await
        .unwrap();
    SnapshotRef {
        msg: message.id,
        len: document.len() as u64,
        b3: hex(&b3),
        taken_ms: 0,
    }
}

fn routed_to(folder: &str, channel_id: i64) -> RemoteRouting {
    let channel = ChannelRef {
        id: channel_id,
        access_hash: channel_id + 1,
    };
    RemoteRouting {
        folder_channels: BTreeMap::from([(
            folder.into(),
            ChannelRoute {
                dialog_id: channel_id,
                channel,
                node_id: Some(1),
            },
        )]),
        known_channels: vec![channel],
    }
}

async fn pin_head(transport: &FakeTransport, channel: ChannelRef, head: &Head) -> i32 {
    let text = format!("{HEAD_PREFIX}{}", serde_json::to_string(head).unwrap());
    let message = transport.send_text(channel, &text).await.unwrap();
    transport.pin_message(channel, message.id).await.unwrap();
    message.id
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
    assert_eq!(decode(&doc, None).unwrap(), plain);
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
fn plaintext_snapshot_is_not_accepted_when_encryption_is_configured() {
    let doc = encode(&catalog(10), None).unwrap();
    assert!(
        decode(&doc, Some(&key())).is_err(),
        "a keyed restore must reject a snapshot that carries no authentication"
    );
}

#[test]
fn a_catalog_from_a_newer_core_schema_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("future.db");
    let connection = rusqlite::Connection::open(&path).unwrap();
    connection
        .execute_batch(
            "CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY, applied_at INTEGER NOT NULL);",
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO schema_migrations(version, applied_at) VALUES (?1, 0)",
            [telefs_core::db::CURRENT_SCHEMA_VERSION + 1],
        )
        .unwrap();
    drop(connection);

    assert!(
        verify_catalog(&path).is_err(),
        "a newer catalog must not be installed by an older core"
    );
}

#[test]
fn heads_from_before_folder_routing_default_to_primary_channel_routes() {
    let head: Head = serde_json::from_str(
        r#"{"v":1,"seq":4,"time":100,"snapshot":{"msg":9,"len":128,"b3":"abc"},"encrypted":false,"prev":null}"#,
    )
    .unwrap();
    assert_eq!(head.routing, RemoteRouting::default());
    assert_eq!(head.prev_routing, RemoteRouting::default());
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
    let head = s.publish(&plain, 1).await.unwrap();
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
async fn encrypted_snapshot_routes_cannot_be_changed_by_editing_the_plaintext_head() {
    let (transport, store, channel_id) = store(Some(key()));
    let channel = store.storage.channel();
    let routing = RemoteRouting {
        folder_channels: BTreeMap::from([(
            "private-folder".into(),
            ChannelRoute {
                dialog_id: 71,
                channel: ChannelRef {
                    id: 71,
                    access_hash: 72,
                },
                node_id: Some(4),
            },
        )]),
        known_channels: vec![ChannelRef {
            id: 71,
            access_hash: 72,
        }],
    };
    store
        .publish_with_routing(&catalog(10), 1, routing.clone())
        .await
        .unwrap();
    let (head_id, mut forged) = store.latest().await.unwrap().unwrap();
    forged.routing = RemoteRouting {
        folder_channels: BTreeMap::from([(
            "tampered-folder".into(),
            ChannelRoute {
                dialog_id: 99,
                channel: ChannelRef {
                    id: 99,
                    access_hash: 100,
                },
                node_id: Some(4),
            },
        )]),
        known_channels: vec![ChannelRef {
            id: 99,
            access_hash: 100,
        }],
    };
    let forged_text = format!("{HEAD_PREFIX}{}", serde_json::to_string(&forged).unwrap());
    transport.unpin_for_test(channel_id, head_id);
    let message = transport.send_text(channel, &forged_text).await.unwrap();
    transport.pin_message(channel, message.id).await.unwrap();

    let (_, restored_routing, _) = store
        .restore_with_routing()
        .await
        .expect("routing must come from the authenticated encrypted snapshot content");
    assert_eq!(restored_routing, routing);
}

#[tokio::test]
async fn encrypted_legacy_snapshot_refuses_untrusted_head_routes() {
    let k = key();
    let (transport, store, _) = store(Some(k.clone()));
    let channel = store.storage.channel();
    let snapshot = legacy_snapshot_ref(&store, &catalog(10), &k).await;
    let head = Head {
        v: 1,
        seq: 1,
        time: 1,
        snapshot,
        sync_position: None,
        encrypted: true,
        prev: None,
        routing: routed_to("tampered", 99),
        prev_routing: RemoteRouting::default(),
        key_envelope: None,
        password_hint: None,
    };
    pin_head(&transport, channel, &head).await;

    assert!(
        store.restore_with_routing().await.is_err(),
        "encrypted legacy snapshots without local trusted routes must not apply the editable head routes"
    );
}

#[tokio::test]
async fn encrypted_legacy_snapshot_does_not_trust_a_plaintext_head_flag() {
    let k = key();
    let (transport, store, _) = store(Some(k.clone()));
    let channel = store.storage.channel();
    let snapshot = legacy_snapshot_ref(&store, &catalog(10), &k).await;
    let head = Head {
        v: 1,
        seq: 1,
        time: 1,
        snapshot,
        sync_position: None,
        encrypted: false,
        prev: None,
        routing: routed_to("tampered", 99),
        prev_routing: RemoteRouting::default(),
        key_envelope: None,
        password_hint: None,
    };
    pin_head(&transport, channel, &head).await;

    assert!(matches!(
        store.restore_with_routing().await,
        Err(SnapshotError::UntrustedLegacyRouting)
    ));
}

#[tokio::test]
async fn encrypted_legacy_fallback_refuses_untrusted_previous_routes() {
    let k = key();
    let (transport, store, _) = store(Some(k.clone()));
    let channel = store.storage.channel();
    let previous = legacy_snapshot_ref(&store, &catalog(10), &k).await;
    let latest_doc = encode(&catalog(20), Some(&k)).unwrap();
    let (latest_message, _) = store
        .storage
        .put_tagged("snapshot", latest_doc.len() as u64, &latest_doc[..])
        .await
        .unwrap();
    let head = Head {
        v: 1,
        seq: 2,
        time: 2,
        snapshot: SnapshotRef {
            msg: latest_message.id,
            len: latest_doc.len() as u64,
            b3: "wrong-hash".into(),
            taken_ms: 0,
        },
        sync_position: None,
        encrypted: true,
        prev: Some((123, previous)),
        routing: RemoteRouting::default(),
        prev_routing: routed_to("tampered-previous", 99),
        key_envelope: None,
        password_hint: None,
    };
    pin_head(&transport, channel, &head).await;

    assert!(
        store.restore_with_routing().await.is_err(),
        "fallback must not apply editable routes from the previous legacy head"
    );
}

#[tokio::test]
async fn encrypted_legacy_fallback_uses_document_encryption_not_head_flag() {
    let k = key();
    let (transport, store, _) = store(Some(k.clone()));
    let channel = store.storage.channel();
    let previous = legacy_snapshot_ref(&store, &catalog(10), &k).await;
    let latest_doc = encode(&catalog(20), Some(&k)).unwrap();
    let (latest_message, _) = store
        .storage
        .put_tagged("snapshot", latest_doc.len() as u64, &latest_doc[..])
        .await
        .unwrap();
    let head = Head {
        v: 1,
        seq: 2,
        time: 2,
        snapshot: SnapshotRef {
            msg: latest_message.id,
            len: latest_doc.len() as u64,
            b3: "wrong-hash".into(),
            taken_ms: 0,
        },
        sync_position: None,
        encrypted: false,
        prev: Some((123, previous)),
        routing: RemoteRouting::default(),
        prev_routing: routed_to("tampered-previous", 99),
        key_envelope: None,
        password_hint: None,
    };
    pin_head(&transport, channel, &head).await;

    assert!(matches!(
        store.restore_with_routing().await,
        Err(SnapshotError::UntrustedLegacyRouting)
    ));
}

#[tokio::test]
async fn only_the_last_two_generations_are_kept() {
    let (t, s, ch) = store(None);
    for i in 1..=4u64 {
        let h = s.publish(&catalog(10 + i as usize), 1).await.unwrap();
        assert_eq!(h.seq, i);
    }
    assert_eq!(t.message_ids(ch).len(), 4, "two snapshots plus two heads");
    assert_eq!(s.restore().await.unwrap(), catalog(14));
}

#[tokio::test]
async fn a_damaged_latest_snapshot_falls_back_to_the_previous_one() {
    let (t, s, ch) = store(None);
    let first = catalog(20);
    s.publish(&first, 1).await.unwrap();
    let h2 = s.publish(&catalog(30), 1).await.unwrap();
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
async fn a_sqlite_invalid_latest_snapshot_falls_back_to_the_previous_one() {
    let (_, store, _) = store(None);
    let valid = catalog(10);
    store.publish(&valid, 1).await.unwrap();
    store.publish(b"not a sqlite database", 1).await.unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let dest = tmp.path().join("restored.db");

    let schema = store.restore_to(&dest).await.unwrap();
    assert_eq!(schema, 4);
    assert_eq!(std::fs::read(dest).unwrap(), valid);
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
            node_id: None,
        },
    );
    let first_routing = RemoteRouting {
        folder_channels: first_routes,
        known_channels: vec![archive],
    };
    s.publish_with_routing(&first, 1, first_routing.clone())
        .await
        .unwrap();

    let mut second_routes = BTreeMap::new();
    second_routes.insert(
        "Other".into(),
        ChannelRoute {
            dialog_id: archive.id,
            channel: archive,
            node_id: None,
        },
    );
    s.publish_with_routing(
        &catalog(30),
        1,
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

    let (restored, routing, _head_id) = s.restore_with_routing().await.unwrap();
    assert_eq!(restored, first);
    assert_eq!(routing, first_routing);
}

#[tokio::test]
async fn concurrent_publishers_detect_a_fork_from_the_same_head() {
    let (transport, original, _) = store(None);
    original.publish(&catalog(10), 1).await.unwrap();
    let (base_id, _) = original.latest().await.unwrap().unwrap();
    transport.set_latency(std::time::Duration::from_millis(1));
    let first = SnapshotStore::new(original.storage.clone(), None);
    let second = SnapshotStore::new(original.storage.clone(), None);
    let first_catalog = catalog(20);
    let second_catalog = catalog(30);

    let (a, b) = tokio::join!(
        first.publish_if_head(&first_catalog, 1, RemoteRouting::default(), Some(base_id)),
        second.publish_if_head(&second_catalog, 1, RemoteRouting::default(), Some(base_id)),
    );
    let head_changed = |result: &Result<Head, SnapshotError>| {
        matches!(
            result,
            Err(SnapshotError::HeadChanged | SnapshotError::HeadChangedAfterPin)
        )
    };
    assert!(
        head_changed(&a) || head_changed(&b),
        "one concurrent publisher must observe the competing head: {a:?}, {b:?}"
    );
}

#[tokio::test]
async fn a_forked_snapshot_head_is_not_selected_as_the_writable_base() {
    let (transport, snapshots, channel) = store(None);
    snapshots.publish(&catalog(10), 1).await.unwrap();
    let (parent_id, parent) = snapshots.latest().await.unwrap().unwrap();
    let peer = snapshots.storage.channel();

    for rows in [20, 30] {
        let bytes = encode(&catalog(rows), None).unwrap();
        let (document, hash) = snapshots
            .storage
            .put_tagged("snapshot", bytes.len() as u64, &bytes[..])
            .await
            .unwrap();
        let head = Head {
            v: 1,
            seq: parent.seq + 1,
            time: rows as i64,
            snapshot: SnapshotRef {
                msg: document.id,
                len: bytes.len() as u64,
                b3: hex(&hash),
                taken_ms: 0,
            },
            sync_position: None,
            encrypted: false,
            prev: Some((parent_id, parent.snapshot.clone())),
            routing: RemoteRouting::default(),
            prev_routing: parent.routing.clone(),
            key_envelope: None,
            password_hint: None,
        };
        let text = format!("{HEAD_PREFIX}{}", serde_json::to_string(&head).unwrap());
        let message = transport.send_text(peer, &text).await.unwrap();
        transport.pin_message(peer, message.id).await.unwrap();
    }

    assert_eq!(
        transport.pinned_messages(peer).await.unwrap().len(),
        3,
        "both conflicting head messages remain available for recovery"
    );
    let result = snapshots.latest().await;

    assert!(
        matches!(result, Err(SnapshotError::HeadChanged)),
        "the two competing catalogs must remain a conflict, not become one writable base: {result:?}"
    );
    assert_eq!(transport.message_ids(channel).len(), 6);
}

async fn doc_id_of(t: &FakeTransport, ch: i64, msg: i32) -> i64 {
    t.get_message(ChannelRef_of(ch), msg)
        .await
        .unwrap()
        .unwrap()
        .doc
        .unwrap()
        .id
}

#[tokio::test]
async fn a_deleted_latest_document_falls_back_to_the_previous_one() {
    let (t, s, ch) = store(None);
    let first = catalog(20);
    s.publish(&first, 1).await.unwrap();
    let h2 = s.publish(&catalog(30), 1).await.unwrap();
    // only the newest document is gone; its pinned head and the previous generation remain
    t.delete_messages(ChannelRef_of(ch), &[h2.snapshot.msg])
        .await
        .unwrap();
    assert!(
        s.latest().await.unwrap().is_some(),
        "the head is still pinned"
    );
    assert_eq!(s.restore().await.unwrap(), first, "previous generation");
    // with both documents gone the original error is reported
    t.delete_messages(ChannelRef_of(ch), &[h2.prev.as_ref().unwrap().1.msg])
        .await
        .unwrap();
    assert!(matches!(
        s.restore().await,
        Err(SnapshotError::MissingDocument)
    ));
}

#[tokio::test]
async fn a_truncated_latest_document_falls_back_to_the_previous_one() {
    let (t, s, ch) = store(None);
    let first = catalog(20);
    s.publish(&first, 1).await.unwrap();
    let h2 = s.publish(&catalog(30), 1).await.unwrap();
    let doc = doc_id_of(&t, ch, h2.snapshot.msg).await;
    t.truncate_document(doc, 40);
    assert_eq!(s.restore().await.unwrap(), first, "previous generation");
}

#[tokio::test(start_paused = true)]
async fn a_transient_failure_on_the_latest_document_does_not_fall_back() {
    let (t, s, _) = store(None);
    s.publish(&catalog(20), 1).await.unwrap();
    s.publish(&catalog(30), 1).await.unwrap();
    // the network is down: restoring an older generation would silently lose recent changes
    t.fail_next("get_file", 1_000, TgError::Io("down".into()));
    assert!(matches!(
        s.restore().await,
        Err(SnapshotError::Storage(e)) if e.transient
    ));
}

#[tokio::test]
async fn an_authorization_failure_on_the_latest_document_does_not_fall_back() {
    let (t, s, _) = store(None);
    let previous = catalog(20);
    s.publish(&previous, 1).await.unwrap();
    s.publish(&catalog(30), 1).await.unwrap();
    // one refusal is answered by copying the authorization; the account stays refused through
    // both copies, so the failure is still final and nothing older is restored
    t.fail_next(
        "get_file",
        3,
        TgError::rpc(401, "AUTH_KEY_UNREGISTERED", None),
    );

    assert!(matches!(
        s.restore().await,
        Err(SnapshotError::Storage(error))
            if !error.transient && error.message.contains("authorization lost")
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
    let head = s.publish(&plain, 1).await.unwrap();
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
    s.publish(&catalog(5), 1).await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("restored.db");
    assert_eq!(s.restore_to(&dest).await.unwrap(), 4);
    assert!(dest.exists());

    let (_t2, s2, _) = store(None);
    s2.publish(b"this is not a database", 1).await.unwrap();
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
            || Ok((catalog(3), 1)),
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
    s.publish(&plain, 1).await.unwrap();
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
    let h = s.publish(&catalog(21), 1).await.unwrap();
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

#[test]
fn the_retention_floor_is_the_oldest_retained_snapshot() {
    let r = |taken_ms| SnapshotRef {
        msg: 1,
        len: 1,
        b3: String::new(),
        taken_ms,
    };
    let head = |snapshot, prev| Head {
        v: 1,
        seq: 2,
        time: 0,
        snapshot,
        sync_position: None,
        encrypted: false,
        prev,
        routing: RemoteRouting::default(),
        prev_routing: RemoteRouting::default(),
        key_envelope: None,
        password_hint: None,
    };
    assert_eq!(head(r(500), None).retention_floor_ms(), 500);
    assert_eq!(head(r(500), Some((7, r(300)))).retention_floor_ms(), 300);
    assert_eq!(
        head(r(500), Some((7, r(0)))).retention_floor_ms(),
        0,
        "unknown age protects everything"
    );
}

#[tokio::test]
async fn published_heads_remember_when_the_catalog_was_taken() {
    let (_t, s, _) = store(None);
    let h1 = s.publish(&catalog(5), 1_000).await.unwrap();
    let h2 = s.publish(&catalog(6), 2_000).await.unwrap();
    assert_eq!((h1.snapshot.taken_ms, h2.snapshot.taken_ms), (1_000, 2_000));
    assert_eq!(h2.retention_floor_ms(), 1_000);
    let h3 = s.publish(&catalog(7), 3_000).await.unwrap();
    assert_eq!(
        h3.retention_floor_ms(),
        2_000,
        "the oldest generation is gone"
    );
}

/// The recovery envelope of the head the channel points at.
async fn recovery(store: &SnapshotStore<FakeTransport>) -> Option<Vec<u8>> {
    store.latest_with_recovery().await.unwrap().unwrap().1
}

#[tokio::test]
async fn the_recovery_envelope_stays_in_the_head_until_it_is_taken_away() {
    let (_, plain, _) = store(Some(key()));
    let rows = catalog(1);
    let keyed = |envelope: Vec<u8>| {
        SnapshotStore::new(plain.storage.clone(), Some(key())).with_recovery(Some(envelope))
    };
    plain.publish(&rows, 1).await.unwrap();
    assert_eq!(recovery(&plain).await, None);

    keyed(vec![7, 8, 9]).publish(&rows, 2).await.unwrap();
    assert_eq!(recovery(&plain).await, Some(vec![7, 8, 9]));
    // A publisher that knows nothing of it, as the computer's, keeps it.
    plain.publish(&rows, 3).await.unwrap();
    assert_eq!(recovery(&plain).await, Some(vec![7, 8, 9]));

    keyed(vec![]).publish(&rows, 4).await.unwrap();
    assert_eq!(recovery(&plain).await, None);
    plain.publish(&rows, 5).await.unwrap();
    assert_eq!(recovery(&plain).await, None);
}

#[tokio::test]
async fn a_head_without_encryption_never_carries_a_recovery_envelope() {
    let (transport, plain, channel) = store(None);
    let setter = SnapshotStore::new(plain.storage.clone(), None).with_recovery(Some(vec![1]));
    setter.publish(&catalog(1), 1).await.unwrap();
    assert_eq!(recovery(&plain).await, None);
    // Nothing for an older release to trip over.
    let pinned = transport
        .pinned_messages(ChannelRef_of(channel))
        .await
        .unwrap();
    assert!(!pinned[0].text.contains("recovery"), "{}", pinned[0].text);
}

/// A file list as a later TeleFS might write it: only its `v` is sure to be there.
async fn pin_newer(t: &FakeTransport, channel: i64) -> i32 {
    let channel = ChannelRef_of(channel);
    let message = t
        .send_text(channel, &format!("{HEAD_PREFIX}{{\"v\":3}}"))
        .await
        .unwrap();
    t.pin_message(channel, message.id).await.unwrap();
    message.id
}

async fn pinned_ids(t: &FakeTransport, channel: i64) -> Vec<i32> {
    let pinned = t.pinned_messages(ChannelRef_of(channel)).await.unwrap();
    pinned.into_iter().map(|message| message.id).collect()
}

fn newer<T: std::fmt::Debug>(result: Result<T, SnapshotError>) {
    assert!(
        matches!(result, Err(SnapshotError::UnsupportedVersion(3))),
        "{result:?}"
    );
}

#[tokio::test]
async fn nothing_is_published_over_a_newer_list() {
    for older in [false, true] {
        let (t, s, ch) = store(None);
        if older {
            s.publish(&catalog(5), 1).await.unwrap();
            s.publish(&catalog(6), 2).await.unwrap();
        }
        pin_newer(&t, ch).await;
        let before = (t.message_ids(ch), pinned_ids(&t, ch).await);

        newer(s.publish(&catalog(7), 3).await);
        assert_eq!((t.message_ids(ch), pinned_ids(&t, ch).await), before);
    }
}

#[tokio::test]
async fn nothing_is_restored_past_a_newer_list() {
    for older in [false, true] {
        let (t, s, ch) = store(None);
        if older {
            s.publish(&catalog(5), 1).await.unwrap();
        }
        pin_newer(&t, ch).await;
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("restored.db");

        newer(s.latest().await);
        newer(s.restore().await);
        newer(s.restore_to(&dest).await);
        assert!(!dest.exists());
    }
}

/// `op` is the publisher's call during which the newer list is pinned: the upload, the post of
/// its own head, or the pin of it.
#[tokio::test]
async fn a_newer_list_that_arrives_during_a_publication_stays_the_latest() {
    for op in ["send_document", "send_text", "pin_message"] {
        let (t, s, ch) = store(None);
        let first = s.publish(&catalog(5), 1).await.unwrap();
        let (first_head, _) = s.latest().await.unwrap().unwrap();
        s.publish(&catalog(6), 2).await.unwrap();
        let (reached, release) = t.pause_next_call(op);
        let pins = t.calls("pin_message");
        let plain = catalog(7);
        let mut publishing = Box::pin(s.publish(&plain, 3));
        tokio::select! {
            _ = &mut publishing => panic!("{op}: expected to wait"),
            () = reached.notified() => {}
        }
        let theirs = pin_newer(&t, ch).await;
        release.notify_one();

        newer(publishing.await);
        assert_eq!(pinned_ids(&t, ch).await[0], theirs, "{op}");
        // the other PC's list, and the parts the older ones name, are all still there
        let messages = t.message_ids(ch);
        for kept in [theirs, first_head, first.snapshot.msg] {
            assert!(messages.contains(&kept), "{op}: {kept} is gone");
        }
        if op != "pin_message" {
            assert_eq!(t.calls("pin_message"), pins + 1, "{op}: ours was pinned");
        }
    }
}

#[tokio::test]
async fn the_drive_sends_and_deletes_nothing_while_its_list_is_newer() {
    use telefs_core::storage::RemoteStorage;
    let (t, s, ch) = store(None);
    let part = s.storage.put_part(5, &b"parts"[..]).await.unwrap();
    let theirs = pin_newer(&t, ch).await;
    newer(s.latest().await);
    let before = t.message_ids(ch);

    let refused = s.storage.put_part(4, &b"more"[..]).await.unwrap_err();
    // a wait the server asked for: the queue's attempts are not spent on it
    assert!(
        refused.transient && refused.retry_after.is_some(),
        "{refused:?}"
    );
    assert!(s.storage.delete(&part).await.is_err());
    assert_eq!(t.message_ids(ch), before);
    assert_eq!(s.storage.get_range(&part, 0, 5).await.unwrap(), b"parts");

    t.unpin_for_test(ch, theirs);
    assert!(s.latest().await.unwrap().is_none());
    s.storage.delete(&part).await.unwrap();
}
