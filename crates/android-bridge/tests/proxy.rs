#![cfg(feature = "grammers")]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use telefs_android_bridge::drives::Device;
use telefs_android_bridge::ffi::{AndroidBackend, AndroidSecretStore, StoreError};
use telefs_android_bridge::proxy::{ProxyConfig, ProxyTest};

#[derive(Default)]
struct Store(Mutex<HashMap<String, Vec<u8>>>);

impl AndroidSecretStore for Store {
    fn get(&self, key: String) -> Result<Option<Vec<u8>>, StoreError> {
        Ok(self.0.lock().unwrap().get(&key).cloned())
    }

    fn put(&self, key: String, value: Vec<u8>) -> Result<(), StoreError> {
        self.0.lock().unwrap().insert(key, value);
        Ok(())
    }

    fn remove(&self, key: String) -> Result<(), StoreError> {
        self.0.lock().unwrap().remove(&key);
        Ok(())
    }
}

fn store() -> Arc<Store> {
    let store = Arc::new(Store::default());
    let creds = br#"{"api_id":12345,"api_hash":"0123456789abcdef0123456789abcdef"}"#;
    store.put("api-creds".into(), creds.to_vec()).unwrap();
    store
}

fn backend(dir: &tempfile::TempDir, store: Arc<Store>) -> Arc<AndroidBackend> {
    let device = Device {
        total_memory_bytes: 4 << 30,
        free_storage_bytes: 8 << 30,
        boot_count: Some(1),
    };
    let dir = dir.path().to_str().unwrap().to_owned();
    AndroidBackend::new(dir, device, store).unwrap()
}

/// A proxy nothing listens on, so nothing leaves this computer.
fn dead() -> ProxyConfig {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    ProxyConfig {
        enabled: true,
        host: "127.0.0.1".into(),
        port: listener.local_addr().unwrap().port(),
        user: "ana maria".into(),
        password: "s3 :/@#?%".into(),
    }
}

#[test]
fn the_proxy_is_kept_in_the_secure_store_and_its_login_is_not_printed() {
    let dir = tempfile::tempdir().unwrap();
    let store = store();
    let config = dead();
    let first = backend(&dir, store.clone());
    assert_eq!(first.proxy().unwrap(), ProxyConfig::default());

    first.set_proxy(config.clone()).unwrap();
    assert!(store.get("proxy".into()).unwrap().is_some());
    drop(first);

    assert_eq!(backend(&dir, store).proxy().unwrap(), config);
    let printed = format!("{config:?}");
    assert!(printed.contains("127.0.0.1"));
    assert!(!printed.contains("ana maria") && !printed.contains("s3 "));
}

#[tokio::test]
async fn testing_a_dead_proxy_says_it_cannot_be_reached() {
    let dir = tempfile::tempdir().unwrap();
    let backend = backend(&dir, store());

    let found = backend.test_proxy(dead()).await.unwrap();

    assert_eq!(found, ProxyTest::Unreachable);
}
