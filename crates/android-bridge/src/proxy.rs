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
        std::fmt::Debug::fmt(&ProxySettings::from(self.clone()), f)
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
        settings
            .save(&*self.secrets)
            .map_err(error::BridgeError::from)?;
        let transport = self.transport.clone();
        runtime::wait(async move { transport.set_proxy(Some(&settings)) })
            .map_err(|_| error::BridgeError::from(error::ErrorCode::NetworkTransient).into())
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
