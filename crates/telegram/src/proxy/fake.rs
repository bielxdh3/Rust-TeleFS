//! A small SOCKS5 server on loopback, standing in for the person's proxy.

use super::ProxySettings;
use std::sync::{Arc, Mutex, PoisonError};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

pub(crate) struct FakeProxy {
    address: std::net::SocketAddr,
    seen: Arc<Mutex<Vec<Vec<u8>>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for FakeProxy {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl FakeProxy {
    /// Asks for `login` when given one, and answers every CONNECT with `reply`. A connection it
    /// accepts is an echo, which says `bye` once the other side stops sending.
    pub(crate) async fn start(bind: &str, login: Option<(&str, &str)>, reply: u8) -> Self {
        let listener = TcpListener::bind(bind).await.expect("a local port");
        let address = listener.local_addr().expect("the bound port");
        let seen = Arc::new(Mutex::new(Vec::new()));
        let login = login.map(|(user, password)| (user.to_owned(), password.to_owned()));
        let task = tokio::spawn({
            let seen = seen.clone();
            async move {
                while let Ok((stream, _)) = listener.accept().await {
                    tokio::spawn(serve(stream, login.clone(), reply, seen.clone()));
                }
            }
        });
        Self {
            address,
            seen,
            task,
        }
    }

    /// The targets asked for, as the bytes of the request: address type, address and port.
    pub(crate) fn seen(&self) -> Vec<Vec<u8>> {
        self.seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub(crate) fn settings(&self, user: &str, password: &str) -> ProxySettings {
        ProxySettings {
            enabled: true,
            host: self.address.ip().to_string(),
            port: self.address.port(),
            user: user.into(),
            password: password.into(),
        }
    }
}

async fn field(stream: &mut TcpStream) -> std::io::Result<Vec<u8>> {
    let mut bytes = vec![0; usize::from(stream.read_u8().await?)];
    stream.read_exact(&mut bytes).await?;
    Ok(bytes)
}

async fn serve(
    mut stream: TcpStream,
    login: Option<(String, String)>,
    reply: u8,
    seen: Arc<Mutex<Vec<Vec<u8>>>>,
) -> std::io::Result<()> {
    stream.read_u8().await?;
    let methods = field(&mut stream).await?;
    let method = if login.is_some() { 2 } else { 0 };
    if !methods.contains(&method) {
        return stream.write_all(&[5, 0xff]).await;
    }
    stream.write_all(&[5, method]).await?;
    if let Some((user, password)) = login {
        stream.read_u8().await?;
        let got = (field(&mut stream).await?, field(&mut stream).await?);
        let right = got == (user.into_bytes(), password.into_bytes());
        stream.write_all(&[1, u8::from(!right)]).await?;
        if !right {
            return Ok(());
        }
    }
    let mut head = [0; 3];
    stream.read_exact(&mut head).await?;
    let kind = stream.read_u8().await?;
    let mut target = vec![kind];
    let rest = match kind {
        1 => 4 + 2,
        4 => 16 + 2,
        _ => {
            let len = stream.read_u8().await?;
            target.push(len);
            usize::from(len) + 2
        }
    };
    let start = target.len();
    target.resize(start + rest, 0);
    stream.read_exact(&mut target[start..]).await?;
    seen.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(target);
    stream
        .write_all(&[5, reply, 0, 1, 0, 0, 0, 0, 0, 0])
        .await?;
    if reply != 0 {
        return Ok(());
    }
    let mut buffer = [0; 1024];
    loop {
        let read = stream.read(&mut buffer).await?;
        if read == 0 {
            break;
        }
        stream.write_all(&buffer[..read]).await?;
    }
    stream.write_all(b"bye").await?;
    stream.shutdown().await
}
