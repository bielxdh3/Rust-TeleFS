//! Opt-in smoke test against a real Telegram *test account*. Ignored by default; it never runs
//! in CI and nothing here touches an account unless these variables are set:
//!
//! - `TELEFS_TEST_API_ID`, `TELEFS_TEST_API_HASH`: the test account owner's own application
//! - `TELEFS_TEST_SESSION_DIR`: folder of a DPAPI-protected session saved by a previous login
//!   (the test never logs in; sign in once with the app using the test account)
//! - `TELEFS_TEST_ALLOW_WRITE=1`: also create a throwaway channel, upload 3 KiB, read it back
//!   and delete the message
//!
//! Run: `cargo test -p telefs-telegram --test live_smoke -- --ignored --nocapture`

#![cfg(all(feature = "grammers", windows))]

use std::sync::Arc;
use telefs_core::storage::RemoteStorage;
use telefs_telegram::channel::ChannelManager;
use telefs_telegram::grammers_impl::{GrammersTransport, MemSession};
use telefs_telegram::secrets::DpapiFileStore;
use telefs_telegram::storage::{StorageConfig, TelegramStorage};
use telefs_telegram::transport::Transport;
use tokio_util::sync::CancellationToken;

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

#[tokio::test]
#[ignore = "needs a Telegram test account; see the file header"]
async fn live_smoke() {
    let (Some(api_id), Some(_api_hash), Some(dir)) = (
        env("TELEFS_TEST_API_ID"),
        env("TELEFS_TEST_API_HASH"),
        env("TELEFS_TEST_SESSION_DIR"),
    ) else {
        eprintln!("TELEFS_TEST_* variables not set: nothing to do");
        return;
    };
    let secrets: Arc<dyn telefs_telegram::secrets::SecretStore> =
        Arc::new(DpapiFileStore::new(dir, b"telefs-telegram-v1").expect("session dir"));
    let session = Arc::new(MemSession::load(&*secrets).expect("session"));
    let t = Arc::new(GrammersTransport::start(
        api_id.parse().expect("api id"),
        session,
        secrets,
    ));
    assert!(
        t.is_authorized().await.expect("connect"),
        "the saved session is not logged in"
    );
    println!("premium: {}", t.is_premium().await.expect("premium"));
    let volumes = ChannelManager::new(t.clone())
        .discover()
        .await
        .expect("discover");
    println!("TeleFS volume channels: {}", volumes.len());

    if env("TELEFS_TEST_ALLOW_WRITE").as_deref() == Some("1") {
        let (info, _) = ChannelManager::new(t.clone())
            .create("TeleFS smoke test")
            .await
            .expect("create");
        let storage = TelegramStorage::new(
            t.clone(),
            info.channel,
            StorageConfig::default(),
            CancellationToken::new(),
        );
        let data: Vec<u8> = (0..3072u32).map(|i| (i % 251) as u8).collect();
        let r = storage
            .put_part(data.len() as u64, &data[..])
            .await
            .expect("upload");
        assert_eq!(
            storage.get_range(&r, 1000, 500).await.expect("range"),
            data[1000..1500]
        );
        storage.delete(&r).await.expect("delete");
        println!("round trip ok; delete the 'TeleFS smoke test' channel by hand");
    }
    t.disconnect();
}
