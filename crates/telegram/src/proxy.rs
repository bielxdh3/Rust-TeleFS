//! SOCKS5 proxy. grammers cannot be given the person's own proxy: it passes the user and password
//! on still percent-encoded, and looks a host name up with a resolver that panics on Android. So
//! it is pointed at a relay of ours on loopback, which knows the real proxy.

use crate::secrets::{SecretError, SecretStore};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinSet;

pub const KEY_PROXY: &str = "proxy";
/// Connections that may be in the relay's sign-in at once.
pub const MAX_WAITING: usize = 64;
/// How long a connection has to sign in to the relay.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the real proxy has to take the connection and the login. Shorter than the Test
/// button waits, so that a proxy that never answers is told apart from a silent Telegram.
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the real proxy has to connect to Telegram, its own sign-in included.
const UPSTREAM_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the answer may go on once the client has stopped sending. Telegram's library only
/// stops when it drops the connection, and a proxy that never closes would keep it for good.
const LINGER: Duration = Duration::from_secs(10);

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxySettings {
    pub enabled: bool,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: String,
}

/// Where the proxy is, never how to sign in to it.
impl std::fmt::Debug for ProxySettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProxySettings")
            .field("enabled", &self.enabled)
            // a whole address pasted into the field would carry the login with it
            .field("host", &self.host.rsplit('@').next().unwrap_or_default())
            .field("port", &self.port)
            .finish_non_exhaustive()
    }
}

impl ProxySettings {
    pub fn load(store: &dyn SecretStore) -> Result<Option<Self>, SecretError> {
        store
            .get(KEY_PROXY)?
            .map(|bytes| {
                // the parser's own message may quote what it read
                serde_json::from_slice(&bytes)
                    .map_err(|_| SecretError::Format("proxy settings".into()))
            })
            .transpose()
    }

    pub fn save(&self, store: &dyn SecretStore) -> Result<(), SecretError> {
        let bytes =
            serde_json::to_vec(self).map_err(|_| SecretError::Format("proxy settings".into()))?;
        store.put(KEY_PROXY, &bytes)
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

fn unreachable(_: std::io::Error) -> ProxyError {
    ProxyError::Unreachable
}

/// A SOCKS5 address type, address and port, as it stands in a request or an answer.
async fn read_address(stream: &mut TcpStream) -> std::io::Result<Vec<u8>> {
    let mut address = vec![stream.read_u8().await?];
    let len = match address[0] {
        1 => 4,
        4 => 16,
        3 => {
            address.push(stream.read_u8().await?);
            usize::from(address[1])
        }
        _ => return Err(std::io::ErrorKind::InvalidData.into()),
    };
    let start = address.len();
    address.resize(start + len + 2, 0);
    stream.read_exact(&mut address[start..]).await?;
    Ok(address)
}

/// A connection to the proxy, signed in.
async fn sign_in(settings: &ProxySettings) -> Result<TcpStream, ProxyError> {
    let ascii: String = settings.password.chars().filter(char::is_ascii).collect();
    let (user, password) = (settings.user.as_bytes(), ascii.as_bytes());
    let (Ok(user_len), Ok(password_len)) = (u8::try_from(user.len()), u8::try_from(password.len()))
    else {
        return Err(ProxyError::Login);
    };
    // the system's resolver: the host may be a name
    let ip: std::net::IpAddr = settings.host.parse().map_err(|_| ProxyError::Unreachable)?;
    let mut stream = TcpStream::connect((ip, settings.port))
        .await
        .map_err(unreachable)?;
    let methods: &[u8] = if user.is_empty() {
        &[5, 1, 0]
    } else {
        &[5, 2, 0, 2]
    };
    stream.write_all(methods).await.map_err(unreachable)?;
    let mut answer = [0; 2];
    stream.read_exact(&mut answer).await.map_err(unreachable)?;
    match answer {
        [5, 0] => {}
        [5, 2] if !user.is_empty() => {
            let login = [&[1, user_len][..], user, &[password_len], password].concat();
            stream.write_all(&login).await.map_err(unreachable)?;
            let mut status = [0; 2];
            stream.read_exact(&mut status).await.map_err(unreachable)?;
            if status[1] != 0 {
                return Err(ProxyError::Unreachable);
            }
        }
        // none of what was offered will do
        [5, _] => return Err(ProxyError::Login),
        _ => return Err(ProxyError::Unreachable),
    }
    Ok(stream)
}

/// A connection through the proxy to `target`: a SOCKS5 address type, address and port.
pub async fn connect_through(
    settings: &ProxySettings,
    target: &[u8],
) -> Result<TcpStream, ProxyError> {
    let mut stream = tokio::time::timeout(SIGN_IN_TIMEOUT, sign_in(settings))
        .await
        .unwrap_or(Err(ProxyError::Unreachable))?;
    let request = [&[5, 1, 0][..], target].concat();
    stream.write_all(&request).await.map_err(unreachable)?;
    let mut head = [0; 3];
    stream.read_exact(&mut head).await.map_err(unreachable)?;
    match head {
        [5, 0, _] => {}
        [5, ..] => return Err(ProxyError::Refused),
        _ => return Err(ProxyError::Unreachable),
    }
    read_address(&mut stream).await.map_err(unreachable)?;
    Ok(stream)
}

/// What every connection to one relay shares.
struct Shared {
    settings: ProxySettings,
    user: String,
    password: String,
    failure: Mutex<Option<ProxyError>>,
}

impl Shared {
    fn failure(&self) -> std::sync::MutexGuard<'_, Option<ProxyError>> {
        self.failure.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A SOCKS5 server on loopback that goes on through the person's proxy. Dropping it closes the
/// port and every connection through it.
pub struct Relay {
    address: std::net::SocketAddr,
    shared: Arc<Shared>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Relay {
    fn drop(&mut self) {
        let _ = &self.task;
    }
}

/// 128 random bits as hex.
fn token() -> Result<String, ProxyError> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|_| ProxyError::NoLoopback)?;
    Ok(format!("{:032x}", u128::from_ne_bytes(bytes)))
}

fn listen() -> std::io::Result<std::net::TcpListener> {
    let listener = std::net::TcpListener::bind("[::1]:0").or_else(|error| {
        // Telegram's library looks an IPv4 address up with a resolver Android does not have.
        if cfg!(target_os = "android") {
            Err(error)
        } else {
            std::net::TcpListener::bind("127.0.0.1:0")
        }
    })?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}

impl Relay {
    /// Must be called inside a Tokio runtime.
    pub fn start(mut settings: ProxySettings) -> Result<Self, ProxyError> {
        // an IPv6 address may be typed in brackets
        settings.host = settings.host.trim().trim_matches(['[', ']']).to_owned();
        // Looking up a pasted address would send it, login included, to the name server.
        let address_part = settings.host.split('%').next().unwrap_or_default();
        if settings.host.contains(['@', '/'])
            || (address_part.contains(':') && address_part.parse::<std::net::Ipv6Addr>().is_err())
        {
            return Err(ProxyError::Unreachable);
        }
        let listener = listen()
            .and_then(TcpListener::from_std)
            .map_err(|_| ProxyError::NoLoopback)?;
        let address = listener.local_addr().map_err(|_| ProxyError::NoLoopback)?;
        let shared = Arc::new(Shared {
            settings,
            user: token()?,
            password: format!("{:032x}", std::process::id()),
            failure: Mutex::default(),
        });
        let task = tokio::spawn(accept(listener, shared.clone()));
        Ok(Self {
            address,
            shared,
            task,
        })
    }

    /// How to sign in to the relay itself.
    pub fn settings(&self) -> ProxySettings {
        ProxySettings {
            enabled: true,
            host: self.address.ip().to_string(),
            port: self.address.port(),
            user: self.shared.user.clone(),
            password: self.shared.password.clone(),
        }
    }

    /// Why the latest connection could not be made.
    pub fn last_failure(&self) -> Option<ProxyError> {
        *self.shared.failure()
    }
}

async fn accept(listener: TcpListener, shared: Arc<Shared>) {
    let waiting = Arc::new(Semaphore::new(MAX_WAITING * 2));
    // dropped with this task, which closes every connection
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((client, _)) => {
                    // without a free place the connection is dropped, which closes it
                    if let Ok(place) = waiting.clone().try_acquire_owned() {
                        connections.spawn(serve(client, place, shared.clone()));
                    }
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            },
            Some(_) = connections.join_next() => {}
        }
    }
}

/// The relay's side of the sign-in: the target asked for, or `None` to close.
async fn greet(client: &mut TcpStream, shared: &Shared) -> std::io::Result<Option<Vec<u8>>> {
    async fn field(client: &mut TcpStream) -> std::io::Result<Vec<u8>> {
        let mut bytes = vec![0; usize::from(client.read_u8().await?)];
        client.read_exact(&mut bytes).await?;
        Ok(bytes)
    }
    let version = client.read_u8().await?;
    let methods = field(client).await?;
    if version != 5 || !methods.contains(&2) {
        client.write_all(&[5, 0xff]).await?;
        return Ok(None);
    }
    client.write_all(&[5, 2]).await?;
    client.read_u8().await?;
    let user = field(client).await?;
    let password = field(client).await?;
    // comparing hashes takes the same time however much of a guess is right
    let right = (blake3::hash(&user) == blake3::hash(shared.user.as_bytes()))
        & (blake3::hash(&password) == blake3::hash(shared.password.as_bytes()));
    let refuse = !right && user.is_empty();
    client.write_all(&[1, u8::from(refuse)]).await?;
    if refuse {
        return Ok(None);
    }
    let mut head = [0; 3];
    client.read_exact(&mut head).await?;
    if head != [5, 1, 0] {
        return Ok(None);
    }
    read_address(client).await.map(Some)
}

async fn serve(mut client: TcpStream, place: OwnedSemaphorePermit, shared: Arc<Shared>) {
    let greeting = tokio::time::timeout(HANDSHAKE_TIMEOUT, greet(&mut client, &shared)).await;
    let Ok(Ok(Some(target))) = greeting else {
        return;
    };
    drop(place);
    let server = tokio::time::timeout(UPSTREAM_TIMEOUT, connect_through(&shared.settings, &target))
        .await
        // signed in by then: it is the way on to Telegram that hangs
        .unwrap_or(Err(ProxyError::Refused));
    *shared.failure() = server.as_ref().err().map(|error| match error {
        ProxyError::Refused => ProxyError::Unreachable,
        other => *other,
    });
    // success, or a general failure: never a connection of our own
    let code = u8::from(server.is_err());
    let answer = [5, code, 0, 1, 0, 0, 0, 0, 0, 0];
    if client.write_all(&answer).await.is_err() {
        return;
    }
    if let Ok(server) = server {
        pass(client, server).await;
    }
}

/// Carries both directions through two fixed buffers, passing each side's end on, until both
/// have ended, one fails, or [`LINGER`] after the client's end.
async fn pass(mut client: TcpStream, mut server: TcpStream) {
    let (mut from_client, mut to_client) = client.split();
    let (mut from_server, mut to_server) = server.split();
    let up = async {
        tokio::io::copy(&mut from_client, &mut to_server)
            .await
            .map(drop)
    };
    let down = async {
        tokio::io::copy(&mut from_server, &mut to_client).await?;
        to_client.shutdown().await
    };
    tokio::pin!(up, down);
    tokio::select! {
        sent = &mut up => if sent.is_ok() {
            let _ = tokio::time::timeout(LINGER, down).await;
        },
        answered = &mut down => if answered.is_ok() {
            let _ = up.await;
        },
    }
}

#[cfg(test)]
pub(crate) mod fake;
#[cfg(test)]
mod tests;
