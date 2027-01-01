//! The SOCKS5 proxy the person chose. The login is a [`Secret`], so it never shows in `Debug`.

use crate::protocol::Secret;
use serde::{Deserialize, Serialize};

/// A SOCKS5 request carries the user and the password in one length byte each.
pub const MAX_PROXY_FIELD: usize = 255;

/// What is saved, as the window is told. The password never comes back.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyInfo {
    pub enabled: bool,
    pub host: String,
    pub port: u16,
    pub user: Secret,
    pub has_password: bool,
}

/// What is typed in the window. `password: None` keeps the saved one.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyForm {
    pub enabled: bool,
    pub host: String,
    pub port: u16,
    pub user: Secret,
    pub password: Option<Secret>,
}

impl std::fmt::Debug for ProxyForm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProxyForm")
            .field("user", &self.user.expose())
            .field("password", &self.password.as_ref().map(Secret::expose))
            .finish_non_exhaustive()
    }
}

impl ProxyForm {
    /// `used`: the proxy is about to be connected to, so it needs a server and a port. One being
    /// switched off only has to fit.
    pub fn validate(&self, used: bool) -> Result<(), &'static str> {
        let host = self.host.trim();
        let password = self.password.as_ref().map_or("", Secret::expose);
        if host.len() > MAX_PROXY_FIELD
            || self.user.expose().len() > MAX_PROXY_FIELD
            || password.len() > MAX_PROXY_FIELD
        {
            return Err("The server, user name and password can have up to 255 characters.");
        }
        // switched on or not: a pasted login would be shown in the window and in `Debug`
        if used && host.contains('@') {
            return Err("Type the user name and password in their own fields.");
        }
        if !used {
            return Ok(());
        }
        // a link or a URL: tg://proxy, https://t.me/proxy?..., http://...
        if host.contains(['/', '?']) {
            return Err(
                "Only a SOCKS5 proxy works. MTProto (tg://proxy) and HTTP proxies are not supported.",
            );
        }
        if host.is_empty() {
            return Err("Type the proxy server.");
        }
        // the transport refuses `server:port`, and then nothing connects at all
        let address = host.trim_matches(['[', ']']);
        let address = address.split('%').next().unwrap_or_default();
        if address.contains(':') && address.parse::<std::net::Ipv6Addr>().is_err() {
            return Err("Type the port in its own field.");
        }
        if self.port == 0 {
            return Err("The port must be between 1 and 65535.");
        }
        Ok(())
    }
}

/// What the Test button found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProxyCheck {
    Works,
    Unreachable,
    Login,
    /// The proxy answers, Telegram does not through it.
    NoAnswer,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::RequestBody;

    fn form(host: &str, port: u16) -> ProxyForm {
        ProxyForm {
            enabled: true,
            host: host.into(),
            port,
            user: Secret::new("login-name"),
            password: Some(Secret::new("login-word")),
        }
    }

    #[test]
    fn a_proxy_in_use_needs_a_socks5_server_and_a_port() {
        for host in ["proxy.example", "10.0.0.1", "::1", "[2001:db8::1]"] {
            assert_eq!(form(host, 1080).validate(true), Ok(()), "{host}");
        }
        for host in [
            "tg://proxy?server=a&port=1&secret=ff",
            "https://t.me/proxy?server=a",
            "http://proxy.example",
        ] {
            let why = form(host, 1080).validate(true).unwrap_err();
            assert!(why.contains("not supported"), "{host}: {why}");
        }
        assert!(form(" ", 1080).validate(true).is_err());
        assert!(form("proxy.example", 0).validate(true).is_err());
        // switching off never gets stuck on what is typed
        assert_eq!(form("", 0).validate(false), Ok(()));
        assert!(form(&"a".repeat(256), 1).validate(false).is_err());
    }

    /// A login pasted with the address would be shown in the window and in `Debug`; a port there
    /// would cut every connection, as a server nobody can reach.
    #[test]
    fn a_login_or_a_port_in_the_server_field_is_refused() {
        for host in ["person:word@proxy.example", "person@proxy.example"] {
            for used in [true, false] {
                assert!(form(host, 1080).validate(used).is_err(), "{host} {used}");
            }
        }
        for host in ["proxy.example:1080", "10.0.0.1:1080", "[::1]:1080"] {
            let why = form(host, 1080).validate(true).unwrap_err();
            assert!(why.contains("port"), "{host}: {why}");
        }
        for host in ["::1", "[2001:db8::1]", "fe80::1%12", " [::1] "] {
            assert_eq!(form(host, 1080).validate(true), Ok(()), "{host}");
        }
    }

    #[test]
    fn the_wire_check_follows_the_switch_and_the_test_always_checks() {
        let mut typed = form("", 0);
        typed.enabled = false;
        let set = RequestBody::SetProxy {
            proxy: typed.clone(),
        };
        assert!(set.validate().is_ok());
        assert!(RequestBody::TestProxy { proxy: typed }.validate().is_err());
    }

    #[test]
    fn debug_never_shows_the_login() {
        let request = RequestBody::SetProxy {
            proxy: form("proxy.example", 1080),
        };
        let info = ProxyInfo {
            user: Secret::new("login-name"),
            ..ProxyInfo::default()
        };
        let text = format!("{request:?} {info:?}");
        assert!(!text.contains("login-name"), "{text}");
        assert!(!text.contains("login-word"), "{text}");
    }
}
