//! Every connection of the real client goes through the proxy. The home data centre is a local
//! black hole, so a connection that skips the proxy is seen there; nothing leaves this computer.

use super::*;
use crate::proxy::fake::FakeProxy;
use crate::proxy::{KEY_PROXY, ProxyError};
use std::net::SocketAddrV4;

fn session_at(address: SocketAddrV4) -> Arc<MemSession> {
    let session = Arc::new(MemSession::default());
    {
        let mut d = session.data();
        let home = d.home_dc;
        let option = d.dc_options.get_mut(&home).expect("home DC address");
        option.ipv4 = address;
        option.ipv6 = "[::1]:9".parse().unwrap();
    }
    session
}

fn start(session: Arc<MemSession>, secrets: MemorySecretStore) -> Arc<GrammersTransport> {
    Arc::new(GrammersTransport::start(1, session, Arc::new(secrets)))
}

/// The bytes a SOCKS5 CONNECT for `address` carries.
fn target(address: SocketAddrV4) -> Vec<u8> {
    let mut bytes = vec![1];
    bytes.extend(address.ip().octets());
    bytes.extend(address.port().to_be_bytes());
    bytes
}

async fn ask(t: &GrammersTransport) {
    let _ = tokio::time::timeout(Duration::from_secs(8), t.is_authorized()).await;
}

#[tokio::test]
async fn a_saved_proxy_carries_the_first_connection() {
    let (address, mut reports) = black_hole();
    let proxy = FakeProxy::start("127.0.0.1:0", Some(("u", "p w")), 5).await;
    let secrets = MemorySecretStore::new();
    proxy.settings("u", "p w").save(&secrets).unwrap();
    let t = start(session_at(address), secrets);
    ask(&t).await;
    assert_eq!(proxy.seen().first(), Some(&target(address)));
    assert!(reports.try_recv().is_err(), "a direct connection was made");
    t.disconnect();
}

#[tokio::test]
async fn turning_the_proxy_on_drops_the_direct_connection_and_off_restores_it() {
    let (address, mut reports) = black_hole();
    let proxy = FakeProxy::start("127.0.0.1:0", None, 5).await;
    let t = start(session_at(address), MemorySecretStore::new());
    let stuck = {
        let t = t.clone();
        tokio::spawn(async move { t.is_authorized().await })
    };
    assert_eq!(
        next_connection_event(&mut reports).await,
        Connection::Opened(1)
    );

    t.set_proxy(Some(&proxy.settings("", ""))).unwrap();
    assert_eq!(
        next_connection_event(&mut reports).await,
        Connection::Closed(1)
    );
    stuck.abort();
    ask(&t).await;
    assert_eq!(proxy.seen().first(), Some(&target(address)));
    assert!(reports.try_recv().is_err(), "a direct connection was made");

    t.set_proxy(None).unwrap();
    let direct = {
        let t = t.clone();
        tokio::spawn(async move { t.is_authorized().await })
    };
    assert_eq!(
        next_connection_event(&mut reports).await,
        Connection::Opened(2)
    );
    direct.abort();
    t.disconnect();
}

#[tokio::test]
async fn upload_connections_go_through_the_proxy() {
    let (address, mut reports) = black_hole();
    let proxy = FakeProxy::start("127.0.0.1:0", None, 5).await;
    let session = session_at(address);
    with_home_key(&session, 1);
    let t = start(session, MemorySecretStore::new());
    t.set_proxy(Some(&proxy.settings("", ""))).unwrap();
    let (lane, client) = t.upload_client(1);
    assert_eq!(lane, 1);
    let _ = tokio::time::timeout(
        Duration::from_secs(8),
        client.invoke(&tl::functions::help::GetNearestDc {}),
    )
    .await;
    assert_eq!(proxy.seen().first(), Some(&target(address)));
    assert!(reports.try_recv().is_err(), "a direct connection was made");
    t.disconnect();
}

#[tokio::test]
async fn a_saved_proxy_that_cannot_be_read_never_means_a_direct_connection() {
    let (address, mut reports) = black_hole();
    let secrets = MemorySecretStore::new();
    secrets.put(KEY_PROXY, b"{not json").unwrap();
    let t = start(session_at(address), secrets);
    ask(&t).await;
    assert!(reports.try_recv().is_err(), "a direct connection was made");
    t.disconnect();
}

#[tokio::test]
async fn the_test_says_what_is_wrong_with_a_proxy() {
    let (address, mut reports) = black_hole();
    let proxy = FakeProxy::start("127.0.0.1:0", Some(("u", "p")), 5).await;
    let t = start(session_at(address), MemorySecretStore::new());
    let mut dead = proxy.settings("u", "p");
    dead.port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    for (settings, expected) in [
        (proxy.settings("u", "wrong"), ProxyError::Login),
        (proxy.settings("u", "p"), ProxyError::Refused),
        (dead, ProxyError::Unreachable),
    ] {
        assert_eq!(t.test_proxy(&settings).await, Err(expected));
    }
    assert!(reports.try_recv().is_err(), "a direct connection was made");
    t.disconnect();
}

#[tokio::test]
async fn the_test_says_a_proxy_that_never_answers_cannot_be_reached() {
    let (address, mut reports) = black_hole();
    // the system takes the connection; nothing ever reads or answers it
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let t = start(session_at(address), MemorySecretStore::new());
    let settings = ProxySettings {
        enabled: true,
        host: "127.0.0.1".into(),
        port: silent.local_addr().unwrap().port(),
        ..Default::default()
    };
    assert_eq!(t.test_proxy(&settings).await, Err(ProxyError::Unreachable));
    assert!(reports.try_recv().is_err(), "a direct connection was made");
    t.disconnect();
}

#[tokio::test]
async fn turning_the_proxy_on_during_an_upload_ends_the_chunk_so_that_it_is_sent_again() {
    let (address, mut reports) = black_hole();
    let proxy = FakeProxy::start("127.0.0.1:0", None, 5).await;
    let session = session_at(address);
    with_home_key(&session, 1);
    let t = start(session, MemorySecretStore::new());
    let (_, client) = t.upload_client(1);
    let in_flight = tokio::spawn(async move {
        client
            .invoke(&tl::functions::help::GetNearestDc {})
            .await
            .map_err(map_err)
    });
    assert_eq!(
        next_connection_event(&mut reports).await,
        Connection::Opened(1)
    );

    t.set_proxy(Some(&proxy.settings("", ""))).unwrap();

    let ended = tokio::time::timeout(Duration::from_secs(8), in_flight)
        .await
        .expect("the chunk stayed on the direct connection")
        .unwrap()
        .expect_err("nothing answered it");
    assert_eq!(
        crate::error::classify(&ended),
        crate::error::Action::RetryNow
    );
    assert_eq!(
        next_connection_event(&mut reports).await,
        Connection::Closed(1)
    );
    let (lane, client) = t.upload_client(1);
    assert_eq!(lane, 1);
    let _ = tokio::time::timeout(
        Duration::from_secs(8),
        client.invoke(&tl::functions::help::GetNearestDc {}),
    )
    .await;
    assert_eq!(proxy.seen().first(), Some(&target(address)));
    assert!(reports.try_recv().is_err(), "a direct connection was made");
    t.disconnect();
}

#[tokio::test]
async fn a_rebuilt_connection_and_another_data_centre_go_through_the_proxy() {
    let (address, mut reports) = black_hole();
    let proxy = FakeProxy::start("127.0.0.1:0", None, 5).await;
    let session = session_at(address);
    // where a download of a file kept in another data centre goes
    let other = {
        let mut d = session.data();
        let home = d.home_dc;
        let id = *d
            .dc_options
            .keys()
            .find(|id| **id != home)
            .expect("a second DC");
        let option = d.dc_options.get_mut(&id).expect("its address");
        option.ipv4 = address;
        option.ipv6 = "[::1]:9".parse().unwrap();
        id
    };
    let t = start(session, MemorySecretStore::new());
    t.set_proxy(Some(&proxy.settings("", ""))).unwrap();
    t.rebuild_main();
    for dc in [None, Some(other)] {
        let before = proxy.seen().len();
        let client = t.client();
        let request = tl::functions::help::GetNearestDc {};
        let _ = tokio::time::timeout(Duration::from_secs(8), async {
            match dc {
                Some(dc) => client.invoke_in_dc(dc, &request).await,
                None => client.invoke(&request).await,
            }
        })
        .await;
        assert!(proxy.seen().len() > before, "{dc:?} did not use the proxy");
    }
    assert!(proxy.seen().iter().all(|seen| *seen == target(address)));
    assert!(reports.try_recv().is_err(), "a direct connection was made");
    t.disconnect();
}

#[tokio::test]
async fn saving_a_switched_off_proxy_cuts_nothing_when_none_was_on() {
    let (address, mut reports) = black_hole();
    let t = start(session_at(address), MemorySecretStore::new());
    let stuck = {
        let t = t.clone();
        tokio::spawn(async move { t.is_authorized().await })
    };
    assert_eq!(
        next_connection_event(&mut reports).await,
        Connection::Opened(1)
    );

    let typed = ProxySettings {
        host: "proxy.example".into(),
        port: 1080,
        ..Default::default()
    };
    t.set_proxy(Some(&typed)).unwrap();

    let cut = tokio::time::timeout(Duration::from_secs(2), reports.recv()).await;
    assert!(cut.is_err(), "the connection in use was cut: {cut:?}");
    stuck.abort();
    t.disconnect();
}
