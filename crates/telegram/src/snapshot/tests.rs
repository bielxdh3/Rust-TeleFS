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
    t.fail_next(
        "get_file",
        1,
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
        encrypted: false,
        prev,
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
