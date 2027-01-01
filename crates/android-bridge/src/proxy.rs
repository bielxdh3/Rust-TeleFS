//! The app's proxy screen: what is typed there, kept with the other secrets and applied at once.

use crate::ffi::{AndroidBackend, BridgeError};
use crate::{error, runtime};
use telefs_telegram::proxy::{ProxyError, ProxySettings};

#[derive(Clone, Default, PartialEq, Eq, uniffi::Record)]
#[uniffi::export(Debug)]
pub struct ProxyConfig {
    pub enabled: bool,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: String,
}

impl std::fmt::Debug for ProxyConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // also Kotlin's toString: the server and port, never the login
        write!(
            f,
            "{}:{} {} {}",
            self.host, self.port, self.user, self.password
        )
    }
}

/// What the Test button found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ProxyTest {
    Works,
    Login,
    Unreachable,
    Refused,
    NoAnswer,
    NoLoopback,
}

impl From<ProxyConfig> for ProxySettings {
    fn from(config: ProxyConfig) -> Self {
        Self {
            enabled: config.enabled,
            host: config.host,
            port: config.port,
            user: config.user,
            password: config.password,
        }
    }
}

impl From<ProxySettings> for ProxyConfig {
    fn from(settings: ProxySettings) -> Self {
        Self {
            enabled: settings.enabled,
            host: settings.host,
            port: settings.port,
            user: settings.user,
            password: settings.password,
        }
    }
}

#[uniffi::export]
impl AndroidBackend {
    pub fn proxy(&self) -> Result<ProxyConfig, BridgeError> {
        let saved = ProxySettings::load(&*self.secrets).map_err(error::BridgeError::from)?;
        Ok(saved.map(Into::into).unwrap_or_default())
    }

    /// Keeps `config` and puts every connection behind it at once.
    pub fn set_proxy(&self, config: ProxyConfig) -> Result<(), BridgeError> {
        let settings = ProxySettings::from(config);
        // Applied before it is saved: a store that cannot be written must not leave the
        // connections direct behind a switch that is on.
        let transport = self.transport.clone();
        let wanted = settings.clone();
        let applied = runtime::wait(async move { transport.set_proxy(Some(&wanted)) });
        settings
            .save(&*self.secrets)
            .map_err(error::BridgeError::from)?;
        applied.map_err(|_| error::BridgeError::from(error::ErrorCode::NetworkTransient).into())
    }

    /// Whether Telegram answers through `config`, which is not saved.
    pub async fn test_proxy(&self, config: ProxyConfig) -> Result<ProxyTest, BridgeError> {
        let transport = self.transport.clone();
        runtime::run(async move {
            let found = match transport.test_proxy(&config.into()).await {
                Ok(()) => ProxyTest::Works,
                Err(ProxyError::Login) => ProxyTest::Login,
                Err(ProxyError::Unreachable) => ProxyTest::Unreachable,
                Err(ProxyError::Refused) => ProxyTest::Refused,
                Err(ProxyError::NoAnswer) => ProxyTest::NoAnswer,
                Err(ProxyError::NoLoopback) => ProxyTest::NoLoopback,
            };
            Ok::<_, error::BridgeError>(found)
        })
        .await
        .map_err(Into::into)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drives::Device;
    use crate::ffi::{AndroidSecretStore, StoreError};
    use std::sync::Arc;

    /// A secure store with no room left for the proxy.
    struct Full;

    impl AndroidSecretStore for Full {
        fn get(&self, key: String) -> Result<Option<Vec<u8>>, StoreError> {
            let creds = br#"{"api_id":12345,"api_hash":"0123456789abcdef0123456789abcdef"}"#;
            Ok((key == "api-creds").then(|| creds.to_vec()))
        }

        fn put(&self, _: String, _: Vec<u8>) -> Result<(), StoreError> {
            Err(StoreError::Failed)
        }

        fn remove(&self, _: String) -> Result<(), StoreError> {
            Ok(())
        }
    }

    #[test]
    fn a_proxy_that_cannot_be_saved_still_carries_the_connections() {
        let dir = tempfile::tempdir().unwrap();
        let device = Device {
            total_memory_bytes: 4 << 30,
            free_storage_bytes: 8 << 30,
            boot_count: Some(1),
        };
        let path = dir.path().to_str().unwrap().to_owned();
        let backend = AndroidBackend::new(path, device, Arc::new(Full)).unwrap();
        let config = ProxyConfig {
            enabled: true,
            host: "127.0.0.1".into(),
            port: 1080,
            ..ProxyConfig::default()
        };

        assert!(
            backend.set_proxy(config).is_err(),
            "the failure is reported"
        );

        assert!(backend.transport.proxied(), "the connections stayed direct");
    }
}
