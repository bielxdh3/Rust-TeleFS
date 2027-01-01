//! SOCKS5 proxy. grammers cannot be given the person's own proxy: it passes the user and password
//! on still percent-encoded, and looks a host name up with a resolver that panics on Android. So
//! it is pointed at a relay of ours on loopback, which knows the real proxy.

use crate::secrets::{SecretError, SecretStore};
use serde::{Deserialize, Serialize};
use std::time::Duration;
use tokio::net::TcpStream;

pub const KEY_PROXY: &str = "proxy";
/// Connections that may be in the relay's sign-in at once.
pub const MAX_WAITING: usize = 64;
/// How long a connection has to sign in to the relay.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxySettings {
    pub enabled: bool,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: String,
}

impl std::fmt::Debug for ProxySettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ProxySettings")
    }
}

impl ProxySettings {
    pub fn load(_store: &dyn SecretStore) -> Result<Option<Self>, SecretError> {
        Ok(None)
    }

    pub fn save(&self, _store: &dyn SecretStore) -> Result<(), SecretError> {
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ProxyError {
    #[error("the proxy cannot be reached")]
    Unreachable,
    #[error("the proxy refused the user name or password")]
    Login,
    #[error("the proxy could not connect to Telegram")]
    Refused,
    #[error("Telegram did not answer through the proxy")]
    NoAnswer,
    #[error("this device has no loopback address for the proxy")]
    NoLoopback,
}

/// A connection through the proxy to `target`: a SOCKS5 address type, address and port.
pub async fn connect_through(
    _settings: &ProxySettings,
    _target: &[u8],
) -> Result<TcpStream, ProxyError> {
    Err(ProxyError::NoAnswer)
}

pub struct Relay(());

impl Relay {
    /// Must be called inside a Tokio runtime.
    pub fn start(_settings: ProxySettings) -> Result<Self, ProxyError> {
        Ok(Self(()))
    }

    /// How to sign in to the relay itself.
    pub fn settings(&self) -> ProxySettings {
        ProxySettings::default()
    }

    /// Why the latest connection could not be made.
    pub fn last_failure(&self) -> Option<ProxyError> {
        None
    }
}

#[cfg(test)]
pub(crate) mod fake;
#[cfg(test)]
mod tests;
