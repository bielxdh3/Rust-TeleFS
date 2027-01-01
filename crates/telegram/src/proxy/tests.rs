use super::fake::FakeProxy;
use super::*;
use crate::secrets::MemorySecretStore;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const USER: &str = "ana maria:/@#?%";
const PASSWORD: &str = "s3 :/@#?% çãõ 漢字";
const V4: &[u8] = &[1, 149, 154, 167, 51, 1, 187];
const V6: &[u8] = &[
    4, 0x20, 1, 0x0b, 0x28, 0xf2, 0x3d, 0xf0, 2, 0, 0, 0, 0, 0, 0, 0, 0x0a, 1, 187,
];

async fn through(relay: &Relay, target: &[u8]) -> Result<TcpStream, ProxyError> {
    connect_through(&relay.settings(), target).await
}

async fn echoes(stream: &mut TcpStream) {
    stream.write_all(b"ping").await.unwrap();
    let mut back = [0; 4];
    stream.read_exact(&mut back).await.unwrap();
    assert_eq!(&back, b"ping");
}

/// Reads until the other side is gone; how it went does not matter.
async fn closed(stream: &mut TcpStream) -> Vec<u8> {
    let mut rest = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(20), stream.read_to_end(&mut rest))
        .await
        .expect("the connection stayed open");
    rest
}

fn address(settings: &ProxySettings) -> (&str, u16) {
    (settings.host.as_str(), settings.port)
}

#[tokio::test]
async fn bytes_pass_with_a_password_of_any_characters() {
    let proxy = FakeProxy::start("127.0.0.1:0", Some((USER, PASSWORD)), 0).await;
    let relay = Relay::start(proxy.settings(USER, PASSWORD)).unwrap();
    let mut stream = through(&relay, V4).await.unwrap();
    echoes(&mut stream).await;
    assert_eq!(proxy.seen(), [V4]);
    assert_eq!(relay.last_failure(), None);
}

#[tokio::test]
async fn the_proxy_may_be_a_name_ipv4_or_ipv6() {
    for (bind, host) in [
        ("127.0.0.1:0", "localhost"),
        ("127.0.0.1:0", "127.0.0.1"),
        ("[::1]:0", "::1"),
    ] {
        let proxy = FakeProxy::start(bind, None, 0).await;
        let mut settings = proxy.settings("", "");
        settings.host = host.into();
        let relay = Relay::start(settings).unwrap();
        for target in [V4, V6] {
            echoes(&mut through(&relay, target).await.expect(host)).await;
        }
        assert_eq!(proxy.seen(), [V4, V6], "{host}");
    }
}

#[tokio::test]
async fn the_relay_listens_on_loopback_with_a_new_token_each_start() {
    let proxy = FakeProxy::start("127.0.0.1:0", None, 0).await;
    let first = Relay::start(proxy.settings("", "")).unwrap().settings();
    let second = Relay::start(proxy.settings("", "")).unwrap().settings();
    assert_eq!(first.host, "::1");
    assert_ne!(first.port, 0);
    for token in [&first.user, &first.password] {
        // 128 bits as hex
        assert!(token.len() >= 32);
        assert!(token.bytes().all(|b| b.is_ascii_alphanumeric()));
    }
    assert_ne!(first.user, first.password);
    assert_ne!(first.password, second.password);
}

#[tokio::test]
async fn a_wrong_login_fails_and_is_told_apart_from_a_dead_proxy() {
    let proxy = FakeProxy::start("127.0.0.1:0", Some((USER, PASSWORD)), 0).await;
    for (user, password) in [(USER, "wrong"), ("", "")] {
        let relay = Relay::start(proxy.settings(user, password)).unwrap();
        assert_eq!(through(&relay, V4).await.err(), Some(ProxyError::Refused));
        assert_eq!(relay.last_failure(), Some(ProxyError::Login), "{user}");
    }
    assert!(proxy.seen().is_empty());

    let gone = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let mut settings = proxy.settings("", "");
    settings.port = gone;
    let relay = Relay::start(settings).unwrap();
    assert!(through(&relay, V4).await.is_err());
    assert_eq!(relay.last_failure(), Some(ProxyError::Unreachable));
}

#[tokio::test]
async fn a_proxy_that_cannot_reach_telegram_says_so() {
    let proxy = FakeProxy::start("127.0.0.1:0", None, 5).await;
    let relay = Relay::start(proxy.settings("", "")).unwrap();
    assert_eq!(through(&relay, V4).await.err(), Some(ProxyError::Refused));
    assert_eq!(relay.last_failure(), Some(ProxyError::Refused));
}

#[tokio::test]
async fn a_stranger_without_the_token_is_closed() {
    let proxy = FakeProxy::start("127.0.0.1:0", None, 0).await;
    let relay = Relay::start(proxy.settings("", "")).unwrap();
    let settings = relay.settings();

    let mut stream = TcpStream::connect(address(&settings)).await.unwrap();
    stream.write_all(&[5, 1, 0]).await.unwrap();
    assert_eq!(closed(&mut stream).await, [5, 0xff]);

    let mut stream = TcpStream::connect(address(&settings)).await.unwrap();
    stream.write_all(&[5, 1, 2]).await.unwrap();
    let mut method = [0; 2];
    stream.read_exact(&mut method).await.unwrap();
    assert_eq!(method, [5, 2]);
    stream.write_all(b"\x01\x03bad\x03bad").await.unwrap();
    assert_eq!(closed(&mut stream).await, [1, 1]);

    assert!(proxy.seen().is_empty());
}

#[tokio::test]
async fn waiting_sign_ins_are_capped_and_time_out() {
    let proxy = FakeProxy::start("127.0.0.1:0", None, 0).await;
    let relay = Relay::start(proxy.settings("", "")).unwrap();
    let settings = relay.settings();
    let started = std::time::Instant::now();
    let mut silent = Vec::new();
    for _ in 0..MAX_WAITING {
        silent.push(TcpStream::connect(address(&settings)).await.unwrap());
    }
    let mut extra = TcpStream::connect(address(&settings)).await.unwrap();
    closed(&mut extra).await;
    assert!(started.elapsed() < HANDSHAKE_TIMEOUT, "closed at once");
    closed(&mut silent[0]).await;
    assert!(started.elapsed() >= HANDSHAKE_TIMEOUT);
}

#[tokio::test]
async fn a_half_close_reaches_the_proxy_and_the_answer_comes_back() {
    let proxy = FakeProxy::start("127.0.0.1:0", None, 0).await;
    let relay = Relay::start(proxy.settings("", "")).unwrap();
    let mut stream = through(&relay, V4).await.unwrap();
    echoes(&mut stream).await;
    stream.shutdown().await.unwrap();
    assert_eq!(closed(&mut stream).await, b"bye");
}

#[tokio::test]
async fn turning_the_relay_off_closes_its_connections() {
    let proxy = FakeProxy::start("127.0.0.1:0", None, 0).await;
    let relay = Relay::start(proxy.settings("", "")).unwrap();
    let settings = relay.settings();
    let mut stream = through(&relay, V4).await.unwrap();
    echoes(&mut stream).await;
    drop(relay);
    closed(&mut stream).await;
    assert!(TcpStream::connect(address(&settings)).await.is_err());
}

#[test]
fn settings_are_kept_and_never_printed() {
    let store = MemorySecretStore::new();
    assert_eq!(ProxySettings::load(&store).unwrap(), None);
    let settings = ProxySettings {
        enabled: true,
        host: "proxy.example".into(),
        port: 1080,
        user: USER.into(),
        password: PASSWORD.into(),
    };
    settings.save(&store).unwrap();
    assert_eq!(
        ProxySettings::load(&store).unwrap().as_ref(),
        Some(&settings)
    );
    let printed = format!("{settings:?}");
    assert!(printed.contains("proxy.example") && printed.contains("1080"));
    assert!(!printed.contains("ana maria") && !printed.contains("s3 "));

    // a whole address pasted into the server field
    let pasted = ProxySettings {
        host: "socks5://ana:hunter2@proxy.example".into(),
        ..settings
    };
    let printed = format!("{pasted:?}");
    assert!(printed.contains("proxy.example"));
    assert!(!printed.contains("ana") && !printed.contains("hunter2"));
}

/// A proxy that takes one connection and never closes it, whatever the other side does.
async fn never_closes() -> ProxySettings {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        stream.read_exact(&mut [0; 3]).await.unwrap();
        stream.write_all(&[5, 0]).await.unwrap();
        stream.read_exact(&mut [0; 10]).await.unwrap();
        stream
            .write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0])
            .await
            .unwrap();
        std::future::pending::<()>().await;
        drop(stream);
    });
    ProxySettings {
        enabled: true,
        host: "127.0.0.1".into(),
        port,
        ..Default::default()
    }
}

#[tokio::test]
async fn a_proxy_that_never_closes_does_not_keep_a_connection_the_client_ended() {
    let relay = Relay::start(never_closes().await).unwrap();
    let mut stream = through(&relay, V4).await.unwrap();
    stream.shutdown().await.unwrap();
    assert!(closed(&mut stream).await.is_empty());
}

/// Looking one of these up would send what was pasted, password and all, to the name server.
#[tokio::test]
async fn a_server_field_that_is_not_a_server_is_never_looked_up() {
    for host in [
        "ana:hunter2@proxy.example",
        "socks5://proxy.example",
        "proxy.example:1080:ana:hunter2",
        "proxy.example:1080",
    ] {
        let settings = ProxySettings {
            enabled: true,
            host: host.into(),
            port: 1080,
            ..Default::default()
        };
        assert_eq!(
            Relay::start(settings).err(),
            Some(ProxyError::Unreachable),
            "{host}"
        );
    }
}
