use super::*;
use crate::ranges::MIB;
use crate::testing::FakeTransport;
use proptest::prelude::*;

fn data(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i * 7 % 251) as u8).collect()
}

fn setup_with(
    cfg: StorageConfig,
) -> (
    Arc<FakeTransport>,
    TelegramStorage<FakeTransport>,
    CancellationToken,
) {
    let t = Arc::new(FakeTransport::new());
    let ch = t.seed_channel("vol", "telefs-volume:1:abc").channel;
    let cancel = CancellationToken::new();
    (
        t.clone(),
        TelegramStorage::new(t, ch, cfg, cancel.clone()),
        cancel,
    )
}

fn setup() -> (Arc<FakeTransport>, TelegramStorage<FakeTransport>) {
    let (t, s, _) = setup_with(StorageConfig::default());
    (t, s)
}

async fn put(s: &TelegramStorage<FakeTransport>, d: &[u8]) -> RemoteRef {
    s.put_part(d.len() as u64, d).await.unwrap()
}

#[test]
fn remote_refs_roundtrip() {
    let c = ChannelRef {
        id: -100123,
        access_hash: -5,
    };
    let r = encode_ref(c, 42);
    assert_eq!(decode_ref(&r), Some((c, 42)));
    for bad in ["", "tg1:1:2", "tg1:a:2:3", "tg1:1:2:3:4", "x1:1:2:3"] {
        assert_eq!(decode_ref(&RemoteRef(bad.into())), None, "{bad}");
    }
}

#[tokio::test]
async fn uploads_stream_as_512k_parts_and_tag_the_caption() {
    for len in [
        1usize,
        1000,
        512 * 1024,
        512 * 1024 + 1,
        3 * 512 * 1024,
        11 * 1024 * 1024 + 5,
    ] {
        let (t, s) = setup();
        let d = data(len);
        let r = put(&s, &d).await;
        let (ch, msg) = decode_ref(&r).unwrap();
        assert_eq!(t.document_bytes(ch.id, msg).unwrap(), d, "len {len}");
        assert_eq!(t.calls("save_file_part"), len.div_ceil(512 * 1024) as u64);
        let caption = t.message_text(ch.id, msg).unwrap();
        assert!(caption.starts_with(CAPTION_TAG) && caption.contains("kind=part"));
        assert!(
            caption.contains(&format!("b3={}", hex(blake3::hash(&d).as_bytes()))),
            "{caption}"
        );
    }
}

#[tokio::test]
async fn folder_routes_store_and_read_parts_in_only_configured_channels() {
    use crate::transport::ChannelRoute;
    use std::collections::BTreeMap;

    let (t, s) = setup();
    let archive = t.seed_channel("archive", "user-owned channel").channel;
    let mut routes = BTreeMap::new();
    routes.insert(
        "Archive".into(),
        ChannelRoute {
            dialog_id: archive.id,
            channel: archive,
            node_id: None,
        },
    );
    s.configure_routes(&routes, &[archive]);

    let remote = s
        .put_part_to(Some("archive".into()), 12, &b"folder bytes"[..])
        .await
        .unwrap();
    let (routed_channel, routed_message) = decode_ref(&remote).unwrap();
    assert_eq!(routed_channel, archive);
    assert_eq!(
        t.document_bytes(archive.id, routed_message).unwrap(),
        b"folder bytes"
    );
    assert_eq!(s.get_range(&remote, 0, 12).await.unwrap(), b"folder bytes");
    assert_eq!(t.message_ids(archive.id).len(), 1);

    let (_t2, unconfigured) = setup();
    let denied = unconfigured.get_range(&remote, 0, 12).await.unwrap_err();
    assert!(denied.message.contains("unconfigured channel"));
}

#[tokio::test]
async fn an_imported_group_document_is_read_by_dialog_and_message_id() {
    let (transport, storage) = setup();
    let dialog = transport.seed_group("Shared files");
    storage.configure_dialog_views(&[dialog.id]);
    let bytes = b"download the existing Telegram file".to_vec();
    let (message_id, size) = transport.seed_document(dialog.id, "notes.txt", bytes.clone());
    let remote = RemoteRef(format!("tg-dialog1:{}:{message_id}", dialog.id));

    assert_eq!(storage.get_range(&remote, 0, size).await.unwrap(), bytes);
    assert_eq!(transport.calls("save_file_part"), 0);
    assert_eq!(transport.calls("send_document"), 0);
}

#[tokio::test]
async fn deleting_a_local_routed_part_keeps_the_selected_channel_copy() {
    use crate::transport::ChannelRoute;
    use std::collections::BTreeMap;

    let (transport, storage) = setup();
    let archive = transport
        .seed_channel("Archive", "user-owned channel")
        .channel;
    let route = ChannelRoute {
        dialog_id: archive.id,
        channel: archive,
        node_id: None,
    };
    storage.configure_routes(&BTreeMap::from([("Archive".into(), route)]), &[archive]);
    let bytes = b"preserve the channel backup";
    let remote = storage
        .put_part_to(Some("Archive".into()), bytes.len() as u64, &bytes[..])
        .await
        .unwrap();
    let (_, message) = decode_ref(&remote).unwrap();

    storage.delete(&remote).await.unwrap();

    assert_eq!(
        transport.document_bytes(archive.id, message),
        Some(bytes.to_vec())
    );
    assert_eq!(transport.calls("delete_messages"), 0);
}

#[tokio::test]
async fn limits_and_bad_streams_are_permanent_errors() {
    let (t, s) = setup();
    assert_eq!(s.max_part_size(), 2_097_152_000);
    assert!(!s.put_part(0, &b""[..]).await.unwrap_err().transient);
    let too_big = s
        .put_part(2_097_152_001, tokio::io::empty())
        .await
        .unwrap_err();
    assert!(
        !too_big.transient && too_big.message.contains("exceeds"),
        "{too_big}"
    );
    assert_eq!(
        t.calls("save_file_part"),
        0,
        "nothing is read or sent for an oversized part"
    );
    // announced 2 MiB, stream has 700 KiB: nothing is published
    let short = s
        .put_part(2 * MIB, &data(700 * 1024)[..])
        .await
        .unwrap_err();
    assert!(
        !short.transient && short.message.contains("shorter"),
        "{short}"
    );
    assert_eq!(t.calls("send_document"), 0);
    s.detect_premium().await.unwrap();
    assert_eq!(s.max_part_size(), 2_097_152_000);
    t.set_premium(true);
    assert!(s.detect_premium().await.unwrap());
    assert_eq!(s.max_part_size(), 4_194_304_000);
    let still = s
        .put_part(2_097_152_001, tokio::io::empty())
        .await
        .unwrap_err();
    assert!(
        still.message.contains("shorter"),
        "premium accepts the size: {still}"
    );
}

#[tokio::test(start_paused = true)]
async fn upload_parallelism_is_bounded() {
    let (t, s, _) = setup_with(StorageConfig {
        upload_parallelism: 4,
        ..StorageConfig::default()
    });
    t.set_latency(Duration::from_millis(50));
    put(&s, &data(10 * 512 * 1024)).await;
    let peak = t.max_in_flight("save_file_part");
    assert!((2..=4).contains(&peak), "peak {peak}");
}

#[tokio::test(start_paused = true)]
async fn a_clean_network_grows_the_upload_pool_from_four_connections() {
    let (t, s) = setup();
    assert_eq!(StorageConfig::default().upload_parallelism, 8);
    assert_eq!(t.current_upload_connections(), 4);
    t.set_connection_cap(8, 1024 * 1024);

    put(&s, &data(16 * 1024 * 1024)).await;

    assert!(
        t.current_upload_connections() > 4,
        "a higher-throughput chunk batch should add one connection"
    );
}

/// One large part keeps eight chunks of 512 KiB in flight (4 MiB, bounded memory) and never more.
#[tokio::test(start_paused = true)]
async fn a_large_part_uploads_eight_chunks_at_once() {
    assert_eq!(StorageConfig::default().upload_parallelism, 8);
    let (t, s) = setup();
    t.set_latency(Duration::from_millis(50));
    put(&s, &data(40 * 512 * 1024)).await;
    assert_eq!(t.calls("save_file_part"), 40);
    assert_eq!(t.max_in_flight("save_file_part"), 8);
}

/// Telegram caps what one connection carries. With a 300 ms round trip and 2 MiB/s per
/// connection a 16 MiB part takes ~8 s on one connection and about a quarter of that on four.
#[tokio::test(start_paused = true)]
async fn chunks_spread_over_four_connections_upload_about_four_times_faster() {
    async fn seconds(lanes: usize) -> f64 {
        let (t, s) = setup();
        t.set_latency(Duration::from_millis(300));
        t.set_connection_cap(lanes, 2 * 1024 * 1024);
        t.set_upload_connections(lanes);
        let start = tokio::time::Instant::now();
        put(&s, &data(16 * 1024 * 1024)).await;
        assert_eq!(t.current_upload_connections(), lanes);
        start.elapsed().as_secs_f64()
    }
    let (one, four) = (seconds(1).await, seconds(4).await);
    eprintln!("one connection {one:.1}s, four connections {four:.1}s");
    assert!(four * 3.0 < one, "one {one:.1}s vs four {four:.1}s");
}

/// Eight connections carry a part about twice as fast as four (the same cap per connection).
#[tokio::test(start_paused = true)]
async fn eight_connections_upload_about_twice_as_fast_as_four() {
    async fn seconds(lanes: usize) -> f64 {
        let (t, s) = setup();
        t.set_latency(Duration::from_millis(50));
        t.set_connection_cap(lanes, 1024 * 1024);
        t.set_upload_connections(lanes);
        let start = tokio::time::Instant::now();
        put(&s, &data(32 * 1024 * 1024)).await;
        assert_eq!(t.current_upload_connections(), lanes);
        start.elapsed().as_secs_f64()
    }
    let (four, eight) = (seconds(4).await, seconds(8).await);
    eprintln!("four connections {four:.1}s, eight connections {eight:.1}s");
    assert!(eight * 1.7 < four, "four {four:.1}s vs eight {eight:.1}s");
}

/// Eight connections carry the 8 parts the volume sends at once about twice as fast as four
/// (the same cap per connection).
#[tokio::test(start_paused = true)]
async fn eight_connections_upload_about_twice_as_fast_as_four_across_parts() {
    async fn seconds(lanes: usize) -> f64 {
        let (t, s) = setup();
        t.set_latency(Duration::from_millis(300));
        t.set_connection_cap(lanes, 1024 * 1024);
        t.set_upload_connections(lanes);
        let s = Arc::new(s);
        let start = tokio::time::Instant::now();
        let mut parts = Vec::new();
        for _ in 0..8 {
            let s = s.clone();
            parts.push(tokio::spawn(async move {
                put(&s, &data(8 * 1024 * 1024)).await;
            }));
        }
        for p in parts {
            p.await.unwrap();
        }
        assert_eq!(t.current_upload_connections(), lanes);
        start.elapsed().as_secs_f64()
    }
    let (four, eight) = (seconds(4).await, seconds(8).await);
    eprintln!("four connections {four:.1}s, eight connections {eight:.1}s");
    assert!(eight * 1.7 < four, "four {four:.1}s vs eight {eight:.1}s");
}

/// Memory held by chunks in flight is bounded: parts in flight times the window of 8 chunks
/// of 512 KiB (4 MiB per part, 32 MiB for the 8 parts the volume sends at once).
#[tokio::test(start_paused = true)]
async fn chunks_in_flight_stay_within_parts_times_the_window() {
    let (t, s) = setup();
    t.set_latency(Duration::from_millis(100));
    let s = Arc::new(s);
    let mut parts = Vec::new();
    for _ in 0..8 {
        let s = s.clone();
        parts.push(tokio::spawn(async move {
            put(&s, &data(20 * 512 * 1024)).await;
        }));
    }
    for p in parts {
        p.await.unwrap();
    }
    let peak = t.max_in_flight("save_file_part");
    assert!(peak <= 8 * 8, "{peak} chunks in flight");
    assert!(peak >= 8 * 8 - 8, "the parts did not overlap: {peak}");
}

#[tokio::test(start_paused = true)]
async fn flood_wait_is_slept_then_retried() {
    let (t, s) = setup();
    t.fail_next(
        "save_file_part",
        1,
        TgError::rpc(420, "FLOOD_WAIT", Some(30)),
    );
    let start = tokio::time::Instant::now();
    put(&s, &data(1000)).await;
    assert!(
        start.elapsed() >= Duration::from_secs(30) && start.elapsed() < Duration::from_secs(33)
    );
    assert_eq!(t.calls("save_file_part"), 2);
}

#[tokio::test(start_paused = true)]
async fn long_flood_waits_are_surfaced_as_transient_without_sleeping() {
    // A wait longer than the configured cap is handed back at once, without a sleep.
    let (t, s, _) = setup_with(StorageConfig {
        flood_cap: Duration::from_secs(120),
        ..StorageConfig::default()
    });
    t.fail_next(
        "send_document",
        1,
        TgError::rpc(420, "FLOOD_WAIT", Some(3600)),
    );
    let start = tokio::time::Instant::now();
    let e = s.put_part(10, &data(10)[..]).await.unwrap_err();
    assert!(e.transient && e.message.contains("3600"), "{e}");
    assert!(start.elapsed() < Duration::from_secs(1));
}

/// Telegram's wait is not the operation's to shorten: the refused publication is not sent again
/// before the wait is over, and it goes through afterwards. Handing the wait back at once would
/// spend the queue's attempts on refusals and fail the upload minutes before the wait ends.
#[tokio::test(start_paused = true)]
async fn an_hour_long_flood_wait_is_sat_out_before_the_publication_is_sent_again() {
    let (t, s, _) = setup_with(StorageConfig::default());
    let channel = s.channel();
    t.fail_next(
        "send_document",
        1,
        TgError::rpc(420, "FLOOD_WAIT", Some(3600)),
    );
    let started = tokio::time::Instant::now();
    let upload = s.clone();
    let put = tokio::spawn(async move { upload.put_part(100, &data(100)[..]).await });

    tokio::time::sleep(Duration::from_secs(3599)).await;
    assert_eq!(
        t.calls("send_document"),
        1,
        "nothing is sent again before the wait is over"
    );

    let remote = put
        .await
        .unwrap()
        .expect("the part goes through once the wait is over");
    assert!(
        started.elapsed() >= Duration::from_secs(3600),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(
        t.calls("send_document"),
        2,
        "the refused send and the accepted one"
    );
    let (published, message) = decode_ref(&remote).unwrap();
    assert_eq!(published, channel);
    assert_eq!(t.message_ids(channel.id), vec![message]);
}

/// Parts refused by the same hour-long wait wait it out together, and each one goes through.
#[tokio::test(start_paused = true)]
async fn parts_refused_by_an_hour_long_flood_wait_all_resume_after_it() {
    let (t, s, _) = setup_with(StorageConfig::default());
    let channel = s.channel();
    let s = Arc::new(s);
    t.fail_next(
        "send_document",
        3,
        TgError::rpc(420, "FLOOD_WAIT", Some(3600)),
    );
    let mut puts = Vec::new();
    for _ in 0..3 {
        let s = s.clone();
        puts.push(tokio::spawn(async move {
            s.put_part(100, &data(100)[..]).await
        }));
    }
    let mut published = Vec::new();
    for put in puts {
        let remote = put
            .await
            .unwrap()
            .expect("each part resumes after the wait");
        published.push(decode_ref(&remote).unwrap().1);
    }

    assert_eq!(
        t.calls("send_document"),
        6,
        "three refused sends and three accepted ones"
    );
    published.sort_unstable();
    let mut stored = t.message_ids(channel.id);
    stored.sort_unstable();
    assert_eq!(stored, published);
}

/// A wait that does not fit in what the operation has left of its active-time budget is still sat
/// out, and the operation then carries on with a fresh budget rather than giving up.
#[tokio::test(start_paused = true)]
async fn a_wait_that_does_not_fit_the_remaining_budget_is_sat_out_and_the_budget_starts_over() {
    let (_t, s, _) = setup_with(StorageConfig::default());
    let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let started = tokio::time::Instant::now();

    let result: Result<(), StorageError> = s
        .inner
        .call_with_timeout("get_message", Some(Duration::from_secs(30)), None, {
            let attempts = attempts.clone();
            move || {
                let n = attempts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                async move {
                    match n {
                        // four attempts without an answer: two minutes of the five-minute budget
                        0..=3 => std::future::pending::<Result<(), TgError>>().await,
                        4 => Err(TgError::rpc(420, "FLOOD_WAIT", Some(3600))),
                        _ => Ok(()),
                    }
                }
            }
        })
        .await;

    result.expect("the operation resumes once the wait is over");
    assert_eq!(attempts.load(std::sync::atomic::Ordering::SeqCst), 6);
    assert!(
        started.elapsed() >= Duration::from_secs(3600 + 120),
        "{:?}",
        started.elapsed()
    );
}

#[tokio::test(start_paused = true)]
async fn connection_errors_back_off_exponentially_then_give_up() {
    let (t, s) = setup();
    t.fail_next("save_file_part", 3, TgError::Io("reset".into()));
    let start = tokio::time::Instant::now();
    put(&s, &data(100)).await;
    // 0.5 + 1 + 2 seconds plus jitter
    assert!(
        start.elapsed() >= Duration::from_millis(3500) && start.elapsed() < Duration::from_secs(5)
    );

    let (t, s) = setup();
    t.fail_next("save_file_part", 100, TgError::Io("down".into()));
    let e = s.put_part(100, &data(100)[..]).await.unwrap_err();
    assert!(e.transient, "{e}");
    assert_eq!(t.calls("save_file_part"), 6, "first try + max_retries");
}

#[tokio::test]
async fn other_rpc_errors_are_permanent_and_not_retried() {
    let (t, s) = setup();
    t.fail_next(
        "save_file_part",
        1,
        TgError::rpc(400, "FILE_PART_INVALID", None),
    );
    let e = s.put_part(100, &data(100)[..]).await.unwrap_err();
    assert!(!e.transient && e.message.contains("FILE_PART_INVALID"));
    assert_eq!(t.calls("save_file_part"), 1);
}

#[tokio::test(start_paused = true)]
async fn cancellation_interrupts_sleeps_and_uploads() {
    let (t, s, cancel) = setup_with(StorageConfig::default());
    t.fail_next(
        "save_file_part",
        1,
        TgError::rpc(420, "FLOOD_WAIT", Some(100)),
    );
    let s2 = s.clone();
    let task = tokio::spawn(async move { s2.put_part(100, &data(100)[..]).await });
    tokio::time::sleep(Duration::from_secs(1)).await;
    cancel.cancel();
    let e = task.await.unwrap().unwrap_err();
    assert!(e.transient && e.message.contains("cancelled"), "{e}");
    let again = s.put_part(100, &data(100)[..]).await.unwrap_err();
    assert!(
        again.message.contains("cancelled"),
        "stays cancelled: {again}"
    );
}

#[tokio::test(start_paused = true)]
async fn cancellation_interrupts_flood_wait_before_retrying_a_document_publish() {
    let (t, s, cancel) = setup_with(StorageConfig::default());
    t.fail_next(
        "send_document",
        1,
        TgError::rpc(420, "FLOOD_WAIT", Some(100)),
    );
    let upload = s.clone();
    let task = tokio::spawn(async move { upload.put_part(100, &data(100)[..]).await });
    while t.calls("send_document") == 0 {
        tokio::task::yield_now().await;
    }
    tokio::task::yield_now().await;

    cancel.cancel();
    let result = tokio::time::timeout(Duration::from_secs(1), task).await;
    assert!(
        result.is_ok(),
        "cancellation must stop a known-rejected publication's flood wait"
    );
    let error = result.unwrap().unwrap().unwrap_err();
    assert!(
        error.transient && error.message.contains("cancelled"),
        "{error}"
    );
    assert_eq!(
        t.calls("send_document"),
        1,
        "a cancelled FLOOD_WAIT must not retry the rejected publication"
    );
}

#[tokio::test(start_paused = true)]
async fn cancellation_interrupts_a_transport_call_that_never_returns() {
    let (t, s, cancel) = setup_with(StorageConfig::default());
    t.set_latency(Duration::from_secs(24 * 60 * 60));
    let upload = s.clone();
    let task = tokio::spawn(async move { upload.put_part(100, &data(100)[..]).await });
    while t.calls("save_file_part") == 0 {
        tokio::task::yield_now().await;
    }

    cancel.cancel();
    let result = tokio::time::timeout(Duration::from_secs(1), task).await;
    assert!(
        result.is_ok(),
        "cancellation must wake the pending transport call"
    );
    let error = result.unwrap().unwrap().unwrap_err();
    assert!(
        error.transient && error.message.contains("cancelled"),
        "{error}"
    );
}

#[tokio::test(start_paused = true)]
async fn cancellation_after_document_persist_reports_the_accepted_message_id() {
    let (t, s, cancel) = setup_with(StorageConfig::default());
    let channel = s.channel();
    t.set_send_document_response_delay(Duration::from_secs(60));
    t.lose_next_send_document_response();
    let upload = s.clone();
    let task = tokio::spawn(async move { upload.put_part(100, &data(100)[..]).await });
    while t.message_ids(channel.id).is_empty() {
        tokio::task::yield_now().await;
    }

    cancel.cancel();
    // The answer is still 60 s away, but the drive is shutting down: one bounded lookup finds
    // the accepted document, so the part is reported without waiting and without a second send.
    let remote = tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .expect("a cancelled publication settles with one bounded lookup")
        .unwrap()
        .unwrap();
    let (published_channel, message_id) = decode_ref(&remote).unwrap();
    assert_eq!(published_channel, channel);
    assert_eq!(t.message_ids(channel.id), vec![message_id]);
    assert!(t.document_bytes(channel.id, message_id).is_some());
}

#[tokio::test(start_paused = true)]
async fn a_publication_with_no_answer_is_sent_again_instead_of_waiting_forever() {
    let (t, s, _) = setup_with(StorageConfig::default());
    let channel = s.channel();
    t.never_answer_next_send_document();

    let remote = tokio::time::timeout(Duration::from_secs(600), s.put_part(100, &data(100)[..]))
        .await
        .expect("a publication whose answer never comes must be retried, not waited on forever")
        .unwrap();

    let (published_channel, message_id) = decode_ref(&remote).unwrap();
    assert_eq!(published_channel, channel);
    assert_eq!(t.message_ids(channel.id), vec![message_id]);
    assert_eq!(t.document_bytes(channel.id, message_id).unwrap(), data(100));
    assert_eq!(t.calls("send_document"), 2);
}

#[tokio::test]
async fn random_id_duplicate_after_lost_response_reconciles_the_accepted_document() {
    let cfg = StorageConfig {
        max_retries: 1,
        ..StorageConfig::default()
    };
    let (t, s, _) = setup_with(cfg);
    let channel = s.channel();
    t.lose_next_send_document_response();
    t.duplicate_reused_random_ids();

    let remote = s
        .put_part(100, &data(100)[..])
        .await
        .expect("RANDOM_ID_DUPLICATE must reconcile the accepted message");

    let (published_channel, message_id) = decode_ref(&remote).unwrap();
    assert_eq!(published_channel, channel);
    assert_eq!(t.message_ids(channel.id), vec![message_id]);
    assert_eq!(t.document_bytes(channel.id, message_id).unwrap(), data(100));
    assert!(
        t.message_text(channel.id, message_id)
            .unwrap()
            .split_ascii_whitespace()
            .any(|word| word.starts_with("tfspub"))
    );
    assert_eq!(t.calls("find_document_by_marker"), 1);
}

#[tokio::test]
async fn prior_part_identity_resolves_by_marker_without_reuploading_bytes() {
    let (t, s) = setup();
    let id = UploadId::new_random().unwrap();
    let expected = s.put_part_with_id(id, 100, &data(100)[..]).await.unwrap();

    assert_eq!(s.resolve_part_upload(id).await.unwrap(), Some(expected));
    assert_eq!(t.calls("send_document"), 1);
    assert_eq!(t.calls("find_document_by_marker"), 1);

    let absent = UploadId::new_random().unwrap();
    let error = s.resolve_part_upload(absent).await.unwrap_err();
    assert!(
        error.transient,
        "missing search results are not authoritative"
    );
}

#[tokio::test]
async fn a_part_the_search_never_finds_is_settled_as_absent_after_its_lookups() {
    let (t, s, _cancel) = setup_with(StorageConfig {
        backoff_base: Duration::from_millis(1),
        backoff_max: Duration::from_millis(2),
        ..StorageConfig::default()
    });
    let absent = UploadId::new_random().unwrap();
    // one lookup is not authoritative; the upload path settles the identity over the whole
    // search window, which is what lets a part the remote never took be sent again
    assert!(s.resolve_part_upload(absent).await.unwrap_err().transient);
    assert_eq!(s.settle_part_upload(absent).await.unwrap(), None);
    assert_eq!(
        t.calls("find_document_by_marker"),
        1 + u64::from(MARKER_LOOKUPS),
        "the search window was not used"
    );
}

#[tokio::test(start_paused = true)]
async fn cancellation_interrupts_a_pending_file_download() {
    let (t, s, cancel) = setup_with(StorageConfig::default());
    let remote = put(&s, &data(100)).await;
    t.set_latency(Duration::from_secs(24 * 60 * 60));
    let download = s.clone();
    let task = tokio::spawn(async move { download.get_range(&remote, 0, 100).await });
    while t.calls("get_file") == 0 {
        tokio::task::yield_now().await;
    }

    cancel.cancel();
    let result = tokio::time::timeout(Duration::from_secs(1), task).await;
    assert!(
        result.is_ok(),
        "cancellation must wake the pending file download"
    );
    let error = result.unwrap().unwrap().unwrap_err();
    assert!(
        error.transient && error.message.contains("cancelled"),
        "{error}"
    );
}

#[tokio::test(start_paused = true)]
async fn cancellation_interrupts_pending_premium_detection() {
    let (t, s, cancel) = setup_with(StorageConfig::default());
    t.set_latency(Duration::from_secs(24 * 60 * 60));
    let storage = s.clone();
    let task = tokio::spawn(async move { storage.detect_premium().await });
    while t.calls("is_premium") == 0 {
        tokio::task::yield_now().await;
    }

    cancel.cancel();
    let result = tokio::time::timeout(Duration::from_secs(1), task).await;
    assert!(result.is_ok(), "cancellation must wake premium detection");
    assert!(
        matches!(result.unwrap().unwrap(), Err(TgError::Other(message)) if message == "cancelled")
    );
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn ranged_downloads_keep_only_the_configured_cell_window_alive() {
    const PARALLELISM: usize = 3;
    let (t, s, _) = setup_with(StorageConfig {
        download_parallelism: PARALLELISM,
        ..StorageConfig::default()
    });
    let d = data(12 * 512 * 1024);
    let remote = put(&s, &d).await;
    t.set_latency(Duration::from_millis(100));

    DownloadTaskProbe::reset();
    assert_eq!(s.get_range(&remote, 0, d.len() as u64).await.unwrap(), d);
    assert_eq!(
        DownloadTaskProbe::peak(),
        PARALLELISM,
        "a range read should keep only its configured number of cell tasks alive"
    );
}

#[tokio::test]
async fn ranged_reads_use_valid_aligned_requests_and_trim() {
    let (t, s) = setup();
    let d = data(3 * MIB as usize + 123);
    let r = put(&s, &d).await;
    assert_eq!(s.get_range(&r, 0, d.len() as u64).await.unwrap(), d);
    for (off, len) in [
        (0u64, 1u64),
        (511 * 1024, 2),
        (MIB - 1, 2),
        (MIB + 5, 700_000),
        (3 * MIB, 123),
    ] {
        assert_eq!(
            s.get_range(&r, off, len).await.unwrap(),
            d[off as usize..(off + len) as usize]
        );
    }
    assert!(
        t.file_requests()
            .iter()
            .all(|(o, l, _)| o % (512 * 1024) == 0 && *l == 512 * 1024)
    );
    assert_eq!(s.get_range(&r, 10, 0).await.unwrap(), Vec::<u8>::new());
    let oob = s.get_range(&r, d.len() as u64 - 1, 2).await.unwrap_err();
    assert!(!oob.transient && oob.message.contains("out of bounds"));
}

#[tokio::test]
async fn ranged_download_writes_each_cell_into_adjacent_output_slices() {
    let (t, s) = setup();
    let d = data(4 * 512 * 1024 + 200);
    let remote = put(&s, &d).await;
    let offset = 7usize;
    let len = 2 * 512 * 1024 + 20;

    let output = s
        .get_range(&remote, offset as u64, len as u64)
        .await
        .unwrap();

    assert_eq!(output, d[offset..offset + len]);
    let mut ranges = t.file_output_ranges();
    ranges.sort_unstable_by_key(|(start, _)| *start);
    assert_eq!(ranges.len(), 3, "one output slice per fetched cell");
    assert_eq!(
        ranges.iter().map(|(_, len)| *len).sum::<usize>(),
        output.len()
    );
    for pair in ranges.windows(2) {
        assert_eq!(
            pair[0].0 + pair[0].1,
            pair[1].0,
            "each fetch writes directly into a disjoint, adjacent slice of the final output"
        );
    }
}

proptest! {
    #[test]
    fn any_range_reads_back_exactly(size in 1usize..(2 * MIB as usize + 7), a in 0usize..4_000_000, b in 0usize..1_500_000) {
        let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        rt.block_on(async {
            let (t, s) = setup();
            let d = data(size);
            let r = put(&s, &d).await;
            let off = a % size;
            let len = b.min(size - off);
            assert_eq!(s.get_range(&r, off as u64, len as u64).await.unwrap(), d[off..off + len]);
            // every request the fake saw was valid (it rejects invalid ones) and on the grid
            assert!(t.file_requests().iter().all(|(o, l, _)| o % 4096 == 0 && 1_048_576 % u64::from(*l) == 0));
        });
    }
}

#[tokio::test]
async fn file_migrate_switches_data_center_and_is_remembered() {
    let (t, s) = setup();
    let r = put(&s, &data(2 * MIB as usize)).await;
    let (ch, msg) = decode_ref(&r).unwrap();
    let doc_id = s.inner.cached(s.inner.channel, msg).unwrap().id;
    t.set_document_dc(doc_id, 5);
    assert_eq!(s.get_range(&r, 0, 100).await.unwrap(), data(100));
    let first = t.file_requests();
    assert_eq!(
        (first[0].2, first[1].2),
        (None, Some(5)),
        "retried on the other DC"
    );
    let n = first.len();
    s.get_range(&r, MIB, 100).await.unwrap();
    assert_eq!(t.file_requests().len(), n + 1, "no second migration");
    assert_eq!(s.inner.cached(s.inner.channel, msg).unwrap().dc, 5);
    let _ = ch;
}

#[tokio::test]
async fn stale_file_references_are_refreshed_once() {
    let (t, s) = setup();
    let d = data(MIB as usize);
    let r = put(&s, &d).await;
    t.expire_file_references();
    let before = t.calls("get_message");
    assert_eq!(s.get_range(&r, 100, 5000).await.unwrap(), d[100..5100]);
    assert_eq!(t.calls("get_message"), before + 1);
    s.get_range(&r, 0, 10).await.unwrap();
    assert_eq!(
        t.calls("get_message"),
        before + 1,
        "the new reference is cached"
    );
}

#[tokio::test]
async fn refresh_failures_are_permanent_when_the_message_is_gone() {
    let (t, s) = setup();
    let r = put(&s, &data(1000)).await;
    let (ch, msg) = decode_ref(&r).unwrap();
    t.expire_file_references();
    t.delete_messages(ch, &[msg]).await.unwrap();
    let e = s.get_range(&r, 0, 10).await.unwrap_err();
    assert!(!e.transient && e.message.contains("gone"), "{e}");
}

#[tokio::test]
async fn references_from_another_channel_or_garbage_are_rejected() {
    let (t, s) = setup();
    let other = t.seed_channel("other", "").channel;
    let foreign = encode_ref(other, 1);
    assert!(!s.get_range(&foreign, 0, 1).await.unwrap_err().transient);
    assert!(!s.delete(&foreign).await.unwrap_err().transient);
    assert!(
        !s.get_range(&RemoteRef("junk".into()), 0, 1)
            .await
            .unwrap_err()
            .transient
    );
}

#[tokio::test]
async fn delete_only_touches_our_own_messages() {
    let (t, s) = setup();
    let r = put(&s, &data(100)).await;
    let (ch, msg) = decode_ref(&r).unwrap();
    let stranger = t.send_text(ch, "someone else's note").await.unwrap();
    let e = s.delete(&encode_ref(ch, stranger.id)).await.unwrap_err();
    assert!(!e.transient && e.message.contains("did not write"));
    assert!(t.message_text(ch.id, stranger.id).is_some());
    s.delete(&r).await.unwrap();
    assert!(t.message_text(ch.id, msg).is_none());
    s.delete(&r).await.unwrap(); // idempotent
}

#[tokio::test]
async fn a_part_lost_by_the_server_is_a_transient_error_so_the_core_resends_it() {
    let (t, s) = setup();
    t.fail_next(
        "send_document",
        1,
        TgError::rpc(400, "FILE_PART_X_MISSING", None),
    );
    let e = s.put_part(100, &data(100)[..]).await.unwrap_err();
    assert!(e.transient, "{e}");
    assert_eq!(
        t.calls("send_document"),
        1,
        "no blind retry: the stream is gone"
    );
    put(&s, &data(100)).await;
}

#[tokio::test(start_paused = true)]
async fn a_metadata_call_with_no_answer_is_sent_again_and_counts_as_a_main_stall() {
    let (t, s, _) = setup_with(StorageConfig::default());
    let channel = s.channel();
    let remote = put(&s, &data(100)).await;
    let (_, id) = decode_ref(&remote).unwrap();
    t.never_answer_next_call("get_message");

    tokio::time::timeout(Duration::from_secs(600), s.delete_message(id))
        .await
        .expect("a metadata call with no answer must be sent again, not waited on forever")
        .unwrap();

    assert!(t.message_ids(channel.id).is_empty());
    assert_eq!(t.main_stalls(), 1);
}

#[derive(Clone, Default)]
struct Captured(Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test(start_paused = true)]
async fn stalls_are_logged_with_what_stalled() {
    // Chunks run on spawned tasks, which a per-future subscriber does not reach, so this one is
    // the process default (no other test in this binary sets one).
    let log = Captured::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer({
            let log = log.clone();
            move || log.clone()
        })
        .with_ansi(false)
        .finish();
    let (t, s, _) = setup_with(StorageConfig::default());
    t.stall_upload_call(1, Duration::from_secs(60));
    t.never_answer_next_send_document();
    t.never_answer_next_call("get_message");

    let _scope = tracing::subscriber::set_default(subscriber);
    let remote = s.put_part(100, &data(100)[..]).await.unwrap();
    let (_, id) = decode_ref(&remote).unwrap();
    s.delete_message(id).await.unwrap();

    let text =
        String::from_utf8(log.0.lock().unwrap_or_else(PoisonError::into_inner).clone()).unwrap();
    assert!(
        text.contains("upload connection 0: chunk 0 got no answer"),
        "{text}"
    );
    assert!(text.contains("publication tfspub"), "{text}");
    assert!(text.contains("get_message got no answer"), "{text}");
}

/// A wait Telegram asks for can hold every upload for the better part of an hour with no chunk
/// in flight and nothing else to see, so it is written down when it starts.
#[tokio::test(start_paused = true)]
async fn a_flood_wait_on_a_publication_is_logged_before_it_is_slept() {
    let log = Captured::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer({
            let log = log.clone();
            move || log.clone()
        })
        .with_ansi(false)
        .finish();
    let (t, s, _) = setup_with(StorageConfig::default());
    t.fail_next(
        "send_document",
        1,
        TgError::rpc(420, "FLOOD_WAIT", Some(2100)),
    );

    let _scope = tracing::subscriber::set_default(subscriber);
    let upload = s.clone();
    let put = tokio::spawn(async move { upload.put_part(100, &data(100)[..]).await });
    tokio::time::sleep(Duration::from_secs(1)).await;

    let text =
        String::from_utf8(log.0.lock().unwrap_or_else(PoisonError::into_inner).clone()).unwrap();
    assert!(text.contains("Telegram asked to wait 2100 s"), "{text}");
    put.await.unwrap().unwrap();
}

/// The time left of a flood wait is what the upload screen shows; it is gone once it is over.
#[tokio::test(start_paused = true)]
async fn the_time_left_of_a_flood_wait_is_reported_until_it_ends() {
    let (t, s, _) = setup_with(StorageConfig::default());
    t.fail_next(
        "send_document",
        1,
        TgError::rpc(420, "FLOOD_WAIT", Some(2100)),
    );
    assert_eq!(s.wait_remaining(), None);

    let upload = s.clone();
    let put = tokio::spawn(async move { upload.put_part(100, &data(100)[..]).await });
    tokio::time::sleep(Duration::from_secs(100)).await;

    let left = s.wait_remaining().expect("a wait is in progress");
    assert!(
        left > Duration::from_secs(1990) && left <= Duration::from_secs(2000),
        "{left:?}"
    );
    put.await.unwrap().unwrap();
    assert_eq!(s.wait_remaining(), None);
}

#[tokio::test(start_paused = true)]
async fn an_accepted_publication_whose_answer_never_came_is_confirmed_once() {
    let (t, s, _) = setup_with(StorageConfig::default());
    let channel = s.channel();
    t.never_answer_next_send_document();
    t.duplicate_reused_random_ids();

    let remote = tokio::time::timeout(Duration::from_secs(600), s.put_part(100, &data(100)[..]))
        .await
        .expect("the part must be confirmed, not left in flight")
        .unwrap();

    let (published_channel, message_id) = decode_ref(&remote).unwrap();
    assert_eq!(published_channel, channel);
    assert_eq!(
        t.message_ids(channel.id),
        vec![message_id],
        "one document, not two"
    );
    assert_eq!(t.document_bytes(channel.id, message_id).unwrap(), data(100));
    assert_eq!(t.calls("find_document_by_marker"), 1);
}

#[tokio::test(start_paused = true)]
async fn a_duplicate_whose_marker_is_not_indexed_yet_is_found_on_the_next_lookup_without_a_second_upload()
 {
    let (t, s, _) = setup_with(StorageConfig::default());
    let channel = s.channel();
    t.lose_next_send_document_response();
    t.duplicate_reused_random_ids();
    t.hide_next_marker_searches(1);

    let remote = s
        .put_part(100, &data(100)[..])
        .await
        .expect("the part must be confirmed once the marker is indexed");

    let (_, message_id) = decode_ref(&remote).unwrap();
    assert_eq!(t.message_ids(channel.id), vec![message_id], "one document");
    assert_eq!(t.calls("find_document_by_marker"), 2);
    assert_eq!(t.calls("save_file_part"), 1, "the bytes are not sent again");
}

#[tokio::test(start_paused = true)]
async fn a_marker_that_stays_unindexed_gives_up_after_a_few_lookups_with_a_transient_error() {
    let (t, s, _) = setup_with(StorageConfig::default());
    t.lose_next_send_document_response();
    t.duplicate_reused_random_ids();
    t.hide_next_marker_searches(100);

    let err = s.put_part(100, &data(100)[..]).await.unwrap_err();

    assert!(err.transient, "{err:?}");
    assert_eq!(
        t.calls("find_document_by_marker"),
        u64::from(MARKER_LOOKUPS)
    );
}

#[tokio::test(start_paused = true)]
async fn a_copied_marker_with_the_same_size_is_not_taken_for_our_publication() {
    let (t, s, _) = setup_with(StorageConfig::default());
    let channel = s.channel();
    let bytes = data(100);
    let id = UploadId::new_random().unwrap();
    let marker = format!("tfspub{}", hex(id.as_bytes()));
    // a copy of our marker, same size, different identity; it is older than the real document
    let copy = t.seed_captioned_document(
        channel.id,
        &format!(
            "{CAPTION_TAG} kind=part id=0000000000000000 b3={} {marker}",
            "00".repeat(32)
        ),
        vec![0xAB; 100],
    );
    t.lose_next_send_document_response();
    t.duplicate_reused_random_ids();

    let remote = s.put_part_with_id(id, 100, &bytes[..]).await.unwrap();

    let (_, accepted) = decode_ref(&remote).unwrap();
    assert_ne!(
        accepted, copy,
        "a copy must not be taken for our publication"
    );
    assert_eq!(t.document_bytes(channel.id, accepted).unwrap(), bytes);
    assert!(
        t.message_text(channel.id, copy).is_some(),
        "an unproven document is never deleted"
    );
}

fn with_archive_route(
    t: &FakeTransport,
    s: &TelegramStorage<FakeTransport>,
) -> crate::transport::ChannelRef {
    use crate::transport::ChannelRoute;
    use std::collections::BTreeMap;

    let archive = t.seed_channel("archive", "user-owned channel").channel;
    let mut routes = BTreeMap::new();
    routes.insert(
        "Archive".into(),
        ChannelRoute {
            dialog_id: archive.id,
            channel: archive,
            node_id: None,
        },
    );
    s.configure_routes(&routes, &[archive]);
    archive
}

#[tokio::test(start_paused = true)]
async fn a_failing_first_channel_does_not_hide_the_part_in_the_next_one() {
    let (t, s, _) = setup_with(StorageConfig::default());
    let archive = with_archive_route(&t, &s);
    let id = UploadId::new_random().unwrap();
    let remote = s
        .put_part_with_id_to(Some("archive".into()), id, 12, &b"folder bytes"[..])
        .await
        .unwrap();
    assert_eq!(decode_ref(&remote).unwrap().0, archive);
    // the primary channel refuses the search; the part is in the routed one
    t.fail_next(
        "find_document_by_marker",
        1,
        TgError::rpc(400, "CHANNEL_PRIVATE", None),
    );

    let found = s.resolve_part_upload(id).await.unwrap();

    assert_eq!(found, Some(remote));
}

#[tokio::test(start_paused = true)]
async fn an_unreadable_channel_is_not_reported_as_a_missing_part() {
    let (t, s, _) = setup_with(StorageConfig::default());
    with_archive_route(&t, &s);
    let id = UploadId::new_random().unwrap();
    // nothing was published; the primary channel refuses the search and the routed one is empty
    t.fail_next(
        "find_document_by_marker",
        1,
        TgError::rpc(400, "CHANNEL_PRIVATE", None),
    );

    let err = s.resolve_part_upload(id).await.unwrap_err();

    assert!(
        err.transient,
        "absence cannot be proven while a channel refuses us: {err:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn alternating_timeouts_and_flood_waits_end_at_one_active_time_deadline() {
    let cfg = StorageConfig::default();
    let (_t, s, _) = setup_with(cfg.clone());
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let started = tokio::time::Instant::now();

    let result: Result<(), StorageError> = s
        .inner
        .call_with_timeout("get_message", Some(cfg.call_timeout), None, {
            let calls = calls.clone();
            move || {
                let n = calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                async move {
                    if n.is_multiple_of(2) {
                        // no answer: this attempt times out
                        std::future::pending::<Result<(), TgError>>().await
                    } else {
                        Err(TgError::rpc(420, "FLOOD_WAIT", Some(120)))
                    }
                }
            }
        })
        .await;

    let err = result.unwrap_err();
    assert!(err.transient, "{err:?}");
    // The default active-time deadline is five minutes, and at most one call timeout past it
    // can run: the operation must not keep alternating until its retry counts run out (which
    // would take about 13 minutes here).
    let elapsed = started.elapsed();
    assert!(elapsed <= Duration::from_secs(330), "{elapsed:?}");
    assert!(calls.load(std::sync::atomic::Ordering::SeqCst) >= 2);
}

#[tokio::test(start_paused = true)]
async fn a_marker_lookup_that_never_answers_is_bounded_and_sent_again() {
    let (t, s, _) = setup_with(StorageConfig::default());
    let channel = s.channel();
    t.lose_next_send_document_response();
    t.duplicate_reused_random_ids();
    t.never_answer_next_call("find_document_by_marker");

    let remote = tokio::time::timeout(Duration::from_secs(600), s.put_part(100, &data(100)[..]))
        .await
        .expect("a silent marker lookup must not hold the part forever")
        .unwrap();

    let (_, message_id) = decode_ref(&remote).unwrap();
    assert_eq!(t.message_ids(channel.id), vec![message_id]);
    assert_eq!(t.calls("save_file_part"), 1);
}

#[tokio::test(start_paused = true)]
async fn a_full_chunk_on_a_slow_uplink_gets_more_time_than_the_base_timeout() {
    // 40 s for 512 KiB is a link of about 100 kbit/s: slow, not stuck.
    let (t, s, _) = setup_with(StorageConfig::default());
    t.stall_upload_call(1, Duration::from_secs(40));

    let started = tokio::time::Instant::now();

    s.put_part(512 * 1024, &data(512 * 1024)[..]).await.unwrap();

    // Given up at 30 s the chunk would have been sent again and finished sooner than the
    // slow answer; waiting for it takes the full 40 s.
    assert!(
        started.elapsed() >= Duration::from_secs(40),
        "{:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn after_a_reset_burst_the_pool_stays_down_while_clean_uploads_continue() {
    let (t, s, _) = setup_with(StorageConfig {
        backoff_base: Duration::from_millis(1),
        ..StorageConfig::default()
    });
    t.set_connection_reset_threshold(2, Duration::from_millis(50));
    let burst = data(4 * MIB as usize);
    s.put_part(burst.len() as u64, &burst[..]).await.unwrap();
    assert_eq!(
        t.lowest_upload_connections(),
        2,
        "the burst halves the pool"
    );

    let more = data(8 * MIB as usize);
    s.put_part(more.len() as u64, &more[..]).await.unwrap();

    assert_eq!(
        t.current_upload_connections(),
        2,
        "chunk batches right after a burst must not grow the pool"
    );
}

#[tokio::test(start_paused = true)]
async fn a_second_reset_burst_after_recovery_and_cooldown_is_simulated_again() {
    // a connection that reset once must be able to reset again: the pool recovers, the growth
    // cooldown ends, the pool grows back above the threshold, and the burst comes again
    let (t, s, _) = setup_with(StorageConfig::default());
    t.set_connection_cap(8, 1024 * 1024);
    t.set_connection_reset_threshold(2, Duration::from_millis(50));
    put(&s, &data(4 * MIB as usize)).await;
    let first = t.connection_resets();
    assert!(first > 0, "the first burst resets");
    assert_eq!(
        t.current_upload_connections(),
        2,
        "the burst halves the pool"
    );

    tokio::time::sleep(Duration::from_secs(61)).await;
    put(&s, &data(64 * MIB as usize)).await;

    assert!(
        t.connection_resets() > first,
        "a second burst must be simulated, not spared for good (resets: {first} then {})",
        t.connection_resets()
    );
}

#[tokio::test(start_paused = true)]
async fn a_routed_part_whose_answer_was_lost_is_found_in_its_own_channel() {
    use crate::transport::ChannelRoute;
    use std::collections::BTreeMap;

    let (t, s) = setup();
    let archive = t.seed_channel("archive", "user-owned channel").channel;
    let mut routes = BTreeMap::new();
    routes.insert(
        "Archive".into(),
        ChannelRoute {
            dialog_id: archive.id,
            channel: archive,
            node_id: None,
        },
    );
    s.configure_routes(&routes, &[archive]);
    t.lose_next_send_document_response();
    t.duplicate_reused_random_ids();

    let remote = s
        .put_part_to(Some("archive".into()), 12, &b"folder bytes"[..])
        .await
        .expect("the duplicate must be looked up in the routed channel");

    let (channel, message) = decode_ref(&remote).unwrap();
    assert_eq!(channel, archive);
    assert_eq!(t.message_ids(archive.id), vec![message]);
    assert_eq!(t.calls("send_document"), 2);
}

#[tokio::test(start_paused = true)]
async fn cancelling_during_a_hung_publication_returns_soon_without_sending_again() {
    let (t, s, cancel) = setup_with(StorageConfig::default());
    let channel = s.channel();
    t.never_answer_next_send_document();
    let started = tokio::time::Instant::now();
    let put = tokio::spawn(async move { s.put_part(100, &data(100)[..]).await });

    tokio::time::sleep(Duration::from_secs(5)).await;
    cancel.cancel();
    let result = tokio::time::timeout(Duration::from_secs(10), put)
        .await
        .expect("a cancelled publication must not wait for the 60 s publish timeout")
        .unwrap();

    assert!(started.elapsed() < Duration::from_secs(15));
    assert_eq!(t.calls("send_document"), 1, "no second send after cancel");
    // the document was accepted before the answer was lost: the bounded lookup finds it
    let remote = result.expect("the accepted document is reported, not orphaned");
    let (_, message) = decode_ref(&remote).unwrap();
    assert_eq!(t.message_ids(channel.id), vec![message]);
}

#[tokio::test(start_paused = true)]
async fn cancelling_a_hung_publication_that_is_not_found_gives_a_transient_error() {
    let (t, s, cancel) = setup_with(StorageConfig::default());
    t.never_answer_next_send_document();
    t.hide_next_marker_searches(1);
    let put = tokio::spawn(async move { s.put_part(100, &data(100)[..]).await });

    tokio::time::sleep(Duration::from_secs(5)).await;
    cancel.cancel();
    let error = tokio::time::timeout(Duration::from_secs(10), put)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();

    assert!(error.transient, "{error:?}");
    assert_eq!(t.calls("send_document"), 1);
    assert_eq!(
        t.calls("find_document_by_marker"),
        1,
        "one lookup, no retries"
    );
}

#[tokio::test(start_paused = true)]
async fn a_45_second_flood_wait_on_publish_is_waited_out_without_a_stall() {
    let (t, s, _) = setup_with(StorageConfig::default());
    let channel = s.channel();
    t.fail_next(
        "send_document",
        1,
        TgError::rpc(420, "FLOOD_WAIT", Some(45)),
    );

    let started = tokio::time::Instant::now();
    let remote = s.put_part(100, &data(100)[..]).await.unwrap();

    assert!(started.elapsed() >= Duration::from_secs(45));
    assert_eq!(t.main_stalls(), 0, "a flood wait is not silence");
    assert_eq!(t.message_ids(channel.id).len(), 1, "one document");
    assert_eq!(
        t.calls("send_document"),
        2,
        "the refused try and the success"
    );
    assert!(decode_ref(&remote).is_some());
}

#[tokio::test(start_paused = true)]
async fn a_flood_wait_over_one_hour_is_returned_for_the_upload_queue() {
    let (t, s, _) = setup_with(StorageConfig::default());
    t.fail_next(
        "send_document",
        1,
        TgError::rpc(420, "FLOOD_WAIT", Some(3601)),
    );

    let error = s.put_part(100, &data(100)[..]).await.unwrap_err();

    assert!(error.transient, "{error:?}");
    assert_eq!(
        error.retry_after,
        Some(Duration::from_secs(3602)),
        "queue retry time must include Telegram's full wait"
    );
    assert_eq!(t.calls("send_document"), 1, "do not retry before the wait");
}

#[tokio::test(start_paused = true)]
async fn a_slow_uplink_with_64_chunks_in_flight_makes_progress_without_stalls() {
    // 2 Mbit/s shared by eight connections, eight parts of eight chunks each: the last chunk
    // waits ~130 s behind the others, but an answer arrives every couple of seconds.
    let (t, s, _) = setup_with(StorageConfig::default());
    t.set_connection_cap(8, 250_000 / 8);
    t.set_upload_connections(8);
    let s = Arc::new(s);
    let bytes = data(4 * MIB as usize);

    let mut puts = tokio::task::JoinSet::new();
    for _ in 0..8 {
        let (s, bytes) = (s.clone(), bytes.clone());
        puts.spawn(async move { s.put_part(bytes.len() as u64, &bytes[..]).await });
    }
    while let Some(done) = puts.join_next().await {
        done.unwrap().unwrap();
    }

    assert_eq!(
        t.calls("save_file_part"),
        64,
        "a chunk waiting behind others is slow, not stalled: nothing is sent twice"
    );
    assert_eq!(t.lowest_upload_connections(), 8, "no halving");
}

#[tokio::test(start_paused = true)]
async fn a_download_with_no_answer_is_sent_again_within_its_own_deadline() {
    // getFile the server never answers must not hold its read until the drive is unmounted
    let (t, s, _) = setup_with(StorageConfig::default());
    let remote = put(&s, &data(100)).await;
    t.never_answer_next_call("get_file");

    let started = tokio::time::Instant::now();
    let read = tokio::time::timeout(Duration::from_secs(600), s.get_range(&remote, 0, 100))
        .await
        .expect("a download with no answer must be sent again, not waited on forever")
        .unwrap();

    assert_eq!(read, data(100));
    assert!(
        started.elapsed() < Duration::from_secs(120),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(t.main_stalls(), 1, "getFile runs on the main connection");
}

#[tokio::test]
async fn a_part_missing_as_grammers_names_it_is_transient_so_the_core_resends_it() {
    // grammers splits the part number off the name: FILE_PART_17_MISSING arrives as
    // FILE_PART_MISSING with value 17, and must not be taken for a permanent error
    let (t, s) = setup();
    t.fail_next(
        "send_document",
        1,
        TgError::Rpc {
            code: 400,
            name: "FILE_PART_MISSING".into(),
            value: Some(17),
        },
    );
    let e = s.put_part(100, &data(100)[..]).await.unwrap_err();
    assert!(e.transient, "{e}");
    assert_eq!(
        t.calls("send_document"),
        1,
        "no blind retry: the stream is gone"
    );
    put(&s, &data(100)).await;
}

#[tokio::test]
async fn a_refreshed_reference_goes_to_the_documents_new_data_center() {
    // after FILE_MIGRATE the explicit DC must not outlive a refresh that moved the document
    let (t, s) = setup();
    let channel = s.channel().id;
    let remote = put(&s, &data(100)).await;
    let (_, id) = decode_ref(&remote).unwrap();
    t.set_message_dc(channel, id, 3);
    t.expire_file_references();
    t.move_message_on_next_lookup(channel, id, 4);

    assert_eq!(s.get_range(&remote, 0, 100).await.unwrap(), data(100));
    assert_eq!(
        t.file_requests().len(),
        3,
        "FILE_MIGRATE, a stale reference, then straight to the new data center"
    );
}

#[tokio::test]
async fn a_document_on_another_data_center_is_read_after_importing_our_authorization() {
    // a data center that does not know the account answers AUTH_KEY_UNREGISTERED until the
    // authorization is exported from the home data center and imported there
    let (t, s) = setup();
    let channel = s.channel().id;
    let remote = put(&s, &data(100)).await;
    let (_, id) = decode_ref(&remote).unwrap();
    t.set_message_dc(channel, id, 4);
    t.require_dc_authorization();

    assert_eq!(s.get_range(&remote, 0, 100).await.unwrap(), data(100));
    assert_eq!(t.calls("import_authorization"), 1);
}

#[tokio::test(start_paused = true)]
async fn a_failed_chunk_ends_the_upload_without_waiting_for_the_others_to_retry() {
    // one chunk fails for good; the chunks still in flight are cut short instead of being
    // retried to the end, and their memory is released at once
    let (t, s, _) = setup_with(StorageConfig::default());
    let len = 3 * PART_SIZE;
    t.fail_next(
        "save_file_part",
        1,
        TgError::rpc(400, "FILE_PART_INVALID", None),
    );
    for nth in 2..=3 {
        t.stall_upload_call(nth, Duration::from_secs(24 * 60 * 60));
    }

    let started = tokio::time::Instant::now();
    let e = s.put_part(len, &data(len as usize)[..]).await.unwrap_err();
    assert!(!e.transient, "{e}");
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "waited {:?} for chunks of an upload that had already failed",
        started.elapsed()
    );
}

#[tokio::test(start_paused = true)]
async fn premium_detection_that_never_answers_gives_up_instead_of_blocking_the_mount() {
    // the premium probe only raises a limit: a probe with no answer ends and keeps the default
    let (t, s, _) = setup_with(StorageConfig::default());
    t.set_latency(Duration::from_secs(24 * 60 * 60));

    let started = tokio::time::Instant::now();
    let result = tokio::time::timeout(Duration::from_secs(600), s.detect_premium())
        .await
        .expect("premium detection must not wait forever");
    assert!(result.is_err(), "{result:?}");
    assert!(
        started.elapsed() <= Duration::from_secs(60),
        "{:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn checking_a_part_sees_that_its_message_was_deleted() {
    let (t, s) = setup();
    let remote = put(&s, b"gone soon").await;
    let (channel, message) = decode_ref(&remote).unwrap();
    s.get_range(&remote, 0, 4).await.unwrap(); // its document is now cached
    s.check_part(&remote).await.unwrap();

    t.delete_messages(channel, &[message]).await.unwrap();

    assert!(s.check_part(&remote).await.is_err());
}

#[cfg(windows)]
#[test]
fn a_failed_read_of_the_synced_channels_never_overwrites_them() {
    use std::os::windows::fs::OpenOptionsExt;

    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("synced-channels.json");
    let channel = |id| ChannelRef { id, access_hash: 1 };

    let (_t, first) = setup();
    first.remember_synced_channels(file.clone()).unwrap();
    first.learn_channels([channel(-1001)]).unwrap();

    // Another program holds the file while the drive mounts, then lets it go.
    let (_t, second) = setup();
    let busy = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&file)
        .unwrap();
    assert!(second.remember_synced_channels(file.clone()).is_err());
    drop(busy);
    second.learn_channels([channel(-1002)]).unwrap();

    let (_t, third) = setup();
    third.remember_synced_channels(file).unwrap();
    assert!(third.synced_channels().contains(&channel(-1001)));
}

/// Copying a folder again checks thousands of parts: one request each floods the account.
#[tokio::test]
async fn many_parts_are_checked_a_hundred_per_request() {
    let (t, s) = setup();
    let mut refs = Vec::new();
    for i in 0..250u32 {
        refs.push(put(&s, &i.to_le_bytes()).await);
    }
    let (channel, message) = decode_ref(&refs[7]).unwrap();
    t.delete_messages(channel, &[message]).await.unwrap();

    let checked = s.check_parts(&refs).await;

    assert_eq!(t.calls("get_messages"), 3);
    assert_eq!(t.calls("get_message"), 0);
    assert_eq!(checked.len(), 250);
    for (i, answer) in checked.iter().enumerate() {
        assert_eq!(answer.is_err(), i == 7, "part {i}: {answer:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_flood_wait_on_a_copy_check_is_counted() {
    let (t, s, _) = setup_with(StorageConfig::default());
    let remote = s.put_part(100, &data(100)[..]).await.unwrap();
    t.fail_next("get_messages", 1, TgError::rpc(420, "FLOOD_WAIT", Some(30)));

    let checked = s.check_parts(std::slice::from_ref(&remote)).await;

    assert!(checked[0].is_ok(), "{checked:?}");
    assert_eq!(t.upload_stats().flood_waits, 1);
}

fn flood(secs: u32) -> TgError {
    TgError::rpc(420, "FLOOD_WAIT", Some(secs))
}

/// Nothing is spaced until Telegram asks to wait; after that the documents that follow are, so
/// the account is not driven into longer waits.
#[tokio::test(start_paused = true)]
async fn publications_are_spaced_only_after_telegram_asks_to_wait() {
    let (t, s) = setup();
    let start = tokio::time::Instant::now();
    for _ in 0..200 {
        put(&s, &data(1000)).await;
    }
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "{:?}",
        start.elapsed()
    );
    t.fail_next("send_document", 1, flood(5));
    let start = tokio::time::Instant::now();
    for _ in 0..41 {
        put(&s, &data(1000)).await;
    }
    let took = start.elapsed();
    assert!(
        took > Duration::from_secs(24) && took < Duration::from_secs(40),
        "{took:?}"
    );
}

/// A wait as long as the quiet spell that ends the spacing: the spell counts from the end of the
/// wait, so what was held does not go out all at once.
#[tokio::test(start_paused = true)]
async fn publications_stay_spaced_after_a_long_wait() {
    let (t, s) = setup();
    t.fail_next("send_document", 1, flood(900));
    let start = tokio::time::Instant::now();
    for _ in 0..41 {
        put(&s, &data(1000)).await;
    }
    let took = start.elapsed();
    assert!(
        took > Duration::from_secs(909) && took < Duration::from_secs(940),
        "{took:?}"
    );
}

/// The wait one publication is told about holds the others too, and shows in the numbers the
/// diagnostics log.
#[tokio::test(start_paused = true)]
async fn a_flood_wait_on_a_publication_holds_the_others_and_is_counted() {
    let (t, s) = setup();
    t.fail_next("send_document", 1, flood(30));
    let s = Arc::new(s);
    let first = tokio::spawn({
        let s = s.clone();
        async move { put(&s, &data(1000)).await }
    });
    tokio::time::sleep(Duration::from_secs(1)).await;
    let stats = t.upload_stats();
    assert_eq!(stats.flood_waits, 1);
    assert!(
        stats.flood_wait_remaining > Duration::from_secs(20),
        "{:?}",
        stats.flood_wait_remaining
    );
    let second = tokio::spawn({
        let s = s.clone();
        async move { put(&s, &data(1000)).await }
    });
    tokio::time::sleep(Duration::from_secs(20)).await;
    assert_eq!(t.calls("send_document"), 1, "sent during the wait");
    first.await.unwrap();
    second.await.unwrap();
}
