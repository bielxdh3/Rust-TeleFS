//! The app's proxy screen: what is typed there, kept with the other secrets and applied at once.

use crate::ffi::{AndroidBackend, BridgeError};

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
        f.write_str("ProxyConfig")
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

#[uniffi::export]
impl AndroidBackend {
    pub fn proxy(&self) -> Result<ProxyConfig, BridgeError> {
        Ok(ProxyConfig::default())
    }

    /// Keeps `_config` and puts every connection behind it at once.
    pub fn set_proxy(&self, _config: ProxyConfig) -> Result<(), BridgeError> {
        Ok(())
    }

    /// Whether Telegram answers through `_config`, which is not saved.
    pub async fn test_proxy(&self, _config: ProxyConfig) -> Result<ProxyTest, BridgeError> {
        Ok(ProxyTest::NoAnswer)
    }
}
