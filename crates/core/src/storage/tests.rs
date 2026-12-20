use super::*;
use crate::error::StorageError;
use std::time::Duration;

async fn put(s: &MemoryStorage, data: &[u8]) -> RemoteRef {
    s.put_part(data.len() as u64, data).await.unwrap()
}

#[tokio::test]
async fn put_get_range_delete_roundtrip() {
    let s = MemoryStorage::new();
    let r = put(&s, b"hello world").await;
    assert_eq!(s.get_range(&r, 0, 11).await.unwrap(), b"hello world");
    assert_eq!(s.get_range(&r, 6, 5).await.unwrap(), b"world");
    assert!(
        s.get_range(&r, 6, 6)
            .await
            .unwrap_err()
            .to_string()
            .contains("permanent")
    );
    s.delete(&r).await.unwrap();
    assert!(!s.contains(&r));
    s.delete(&r).await.unwrap(); // idempotent
    assert!(!s.get_range(&r, 0, 1).await.unwrap_err().transient);
}

#[tokio::test]
async fn refs_are_unique_and_counted() {
    let s = MemoryStorage::new();
    let a = put(&s, b"x").await;
    let b = put(&s, b"x").await;
    assert_ne!(a, b);
    assert_eq!(
        (s.part_count(), s.stored_bytes(), s.calls(Op::Put)),
        (2, 2, 2)
    );
}

#[tokio::test]
async fn fail_nth_call_only() {
    let s = MemoryStorage::new();
    s.fail_nth(Op::Put, 2, Fault::Transient);
    put(&s, b"1").await;
    let e = s.put_part(1, &b"2"[..]).await.unwrap_err();
    assert_eq!(e, StorageError::transient("injected"));
    put(&s, b"3").await;
    assert_eq!(s.part_count(), 2);
}

#[tokio::test]
async fn fail_next_and_permanent_and_clear() {
    let s = MemoryStorage::new();
    s.fail_next(Op::Put, 2, Fault::Permanent);
    assert!(!s.put_part(1, &[1u8][..]).await.unwrap_err().transient);
    assert!(s.put_part(1, &[1u8][..]).await.is_err());
    put(&s, b"ok").await;
    s.fail_always(Op::Get, Fault::Transient);
    let r = put(&s, b"z").await;
    assert!(s.get_range(&r, 0, 1).await.unwrap_err().transient);
    s.clear_faults();
    assert!(s.get_range(&r, 0, 1).await.is_ok());
}

#[tokio::test]
async fn corruption_flips_bytes_without_error() {
    let s = MemoryStorage::new();
    let r = put(&s, b"abcdef").await;
    s.corrupt_next_gets(1);
    assert_ne!(s.get_range(&r, 0, 6).await.unwrap(), b"abcdef");
    assert_eq!(s.get_range(&r, 0, 6).await.unwrap(), b"abcdef");
    s.corrupt(&r);
    assert_ne!(s.get_range(&r, 0, 6).await.unwrap(), b"abcdef");
}

#[tokio::test(start_paused = true)]
async fn latency_delays_calls() {
    let s = MemoryStorage::new();
    s.set_latency(Duration::from_secs(5));
    let t = tokio::time::Instant::now();
    put(&s, b"x").await;
    assert!(t.elapsed() >= Duration::from_secs(5));
}

#[tokio::test]
async fn put_part_streams_exactly_len_bytes() {
    let s = MemoryStorage::new();
    let short = s.put_part(10, &b"abc"[..]).await.unwrap_err();
    assert!(
        !short.transient,
        "a reader shorter than announced is a caller bug"
    );
    let r = s.put_part(3, &b"abcdef"[..]).await.unwrap();
    assert_eq!(s.get_range(&r, 0, 3).await.unwrap(), b"abc");
    assert_eq!(s.part_count(), 1, "the failed upload stored nothing");
}

#[tokio::test]
async fn limits_and_counters() {
    let s = MemoryStorage::new();
    assert_eq!(s.max_part_size(), u64::MAX);
    s.set_max_part_size(1000);
    assert_eq!(s.max_part_size(), 1000);
    let r = put(&s, &[0u8; 100]).await;
    s.get_range(&r, 10, 20).await.unwrap();
    assert_eq!(s.get_bytes(), 20);
    s.corrupt_at(&r, 50);
    let d = s.get_range(&r, 0, 100).await.unwrap();
    assert_eq!(d.iter().position(|b| *b != 0), Some(50));
}

#[tokio::test]
async fn a_throughput_limit_paces_each_upload_by_its_size() {
    let s = MemoryStorage::new();
    s.set_throughput(64 << 10);
    let started = std::time::Instant::now();
    put(&s, &vec![7u8; 32 << 10]).await;
    assert!(
        started.elapsed() >= Duration::from_millis(450),
        "32 KiB at 64 KiB/s took {:?}",
        started.elapsed()
    );
}
