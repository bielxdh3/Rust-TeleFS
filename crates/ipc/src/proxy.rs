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
