//! Per-user named pipe transport. No TCP, no open ports.
//!
//! - The pipe name embeds the user's SID.
//! - The DACL admits only that SID (`winsec::pipe_sddl`).
//! - The first instance is created with `FILE_FLAG_FIRST_PIPE_INSTANCE`, so nobody can squat the
//!   name before us; remote clients are rejected (`PIPE_REJECT_REMOTE_CLIENTS`).
//! - Every accepted connection is additionally checked: the client process must belong to the
//!   same user SID, otherwise it is dropped. Clients check the server the same way.

use crate::winsec::{self, PipeSecurity};
use std::io;
use std::os::windows::io::AsRawHandle;
use std::time::Duration;
use tokio::net::windows::named_pipe::{
    ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
};

pub use tokio::net::windows::named_pipe::{
    NamedPipeClient as PipeClient, NamedPipeServer as PipeStream,
};

/// `\\.\pipe\telefs-agent-<SID of the current user>`.
pub fn default_pipe_name() -> io::Result<String> {
    Ok(format!(
        r"\\.\pipe\telefs-agent-{}",
        winsec::sid_to_string(&winsec::current_user_sid()?)?
    ))
}

pub struct PipeListener {
    name: String,
    security: PipeSecurity,
    expected_sid: Vec<u8>,
    next: NamedPipeServer,
}

impl PipeListener {
    /// Create the first instance of the current user's pipe. Fails if the name is already taken.
    pub fn bind(name: &str) -> io::Result<Self> {
        Self::bind_expecting(name, winsec::current_user_sid()?)
    }

    /// Like `bind` but admits only clients whose SID equals `expected_sid` (tests use a foreign SID
    /// to prove that other users are refused).
    pub fn bind_expecting(name: &str, expected_sid: Vec<u8>) -> io::Result<Self> {
        let security = PipeSecurity::for_sid(&winsec::current_user_sid()?)?;
        let next = Self::instance(name, &security, true)?;
        Ok(Self {
            name: name.to_owned(),
            security,
            expected_sid,
            next,
        })
    }

    fn instance(name: &str, security: &PipeSecurity, first: bool) -> io::Result<NamedPipeServer> {
        let mut o = ServerOptions::new();
        o.first_pipe_instance(first)
            .reject_remote_clients(true)
            .max_instances(64);
        // SAFETY: `security.as_raw()` points at a SECURITY_ATTRIBUTES that lives as long as `security`.
        unsafe { o.create_with_security_attributes_raw(name, security.as_raw()) }
    }

    pub fn security_sddl(&self) -> io::Result<String> {
        self.security.to_sddl()
    }

    /// Wait for the next client of the right user; clients of other users are disconnected.
    pub async fn accept(&mut self) -> io::Result<NamedPipeServer> {
        loop {
            self.next.connect().await?;
            let fresh = Self::instance(&self.name, &self.security, false)?;
            let conn = std::mem::replace(&mut self.next, fresh);
            match winsec::client_sid(conn.as_raw_handle()) {
                Ok(sid) if sid == self.expected_sid => return Ok(conn),
                _ => {
                    let _ = conn.disconnect();
                }
            }
        }
    }
}

/// Connect to the agent's pipe, waiting up to ten seconds while all instances are busy (an agent
/// under load is slow to offer the next one), and check that the server runs as the current user.
pub async fn connect(name: &str) -> io::Result<NamedPipeClient> {
    const ERROR_PIPE_BUSY: i32 = 231;
    let mut tries = 0;
    let client = loop {
        match ClientOptions::new().open(name) {
            Ok(c) => break c,
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) && tries < 500 => {
                tries += 1;
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Err(e) => return Err(e),
        }
    };
    if winsec::server_sid(client.as_raw_handle())? != winsec::current_user_sid()? {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the pipe server runs as another user",
        ));
    }
    Ok(client)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conn::{Client, Handler, serve_connection};
    use crate::protocol::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::broadcast;

    static N: AtomicUsize = AtomicUsize::new(0);

    fn unique_name() -> String {
        format!(
            r"\\.\pipe\telefs-ipc-test-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        )
    }

    struct Pong(broadcast::Sender<Event>);

    impl Handler for Pong {
        async fn handle(&self, _b: RequestBody) -> Result<ResponseBody, ErrorBody> {
            Ok(ResponseBody::Ack)
        }

        fn subscribe(&self) -> broadcast::Receiver<Event> {
            self.0.subscribe()
        }
    }

    #[tokio::test]
    async fn same_user_connects_and_talks() {
        let name = unique_name();
        let mut l = PipeListener::bind(&name).unwrap();
        let h = Arc::new(Pong(broadcast::channel(4).0));
        tokio::spawn(async move {
            let s = l.accept().await.unwrap();
            serve_connection(s, h).await;
        });
        let mut c = Client::new(connect(&name).await.unwrap());
        assert_eq!(
            c.call(RequestBody::Status).await.unwrap(),
            ResponseBody::Ack
        );
    }

    #[tokio::test]
    async fn a_client_waits_for_a_server_too_busy_to_offer_the_next_instance() {
        let name = unique_name();
        let mut l = PipeListener::bind(&name).unwrap();
        let _first = connect(&name).await.unwrap(); // takes the only instance
        let second = {
            let name = name.clone();
            tokio::spawn(async move { connect(&name).await })
        };
        tokio::time::sleep(Duration::from_millis(2500)).await;
        let _accepted = l.accept().await.unwrap();
        second.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn a_second_listener_cannot_take_the_name() {
        let name = unique_name();
        let _first = PipeListener::bind(&name).unwrap();
        assert!(
            PipeListener::bind(&name).is_err(),
            "FILE_FLAG_FIRST_PIPE_INSTANCE must refuse a squatter"
        );
    }

    #[tokio::test]
    async fn a_client_of_another_sid_is_refused() {
        let name = unique_name();
        // Pretend the only admitted user is S-1-5-18 (SYSTEM): we are not, so we must be dropped.
        let system_sid = vec![1, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0];
        let mut l = PipeListener::bind_expecting(&name, system_sid).unwrap();
        let acc = tokio::spawn(async move {
            tokio::time::timeout(Duration::from_millis(500), l.accept()).await
        });
        let c = connect(&name).await.unwrap();
        // the server dropped us: any request now fails instead of being answered
        let mut c = Client::new(c);
        assert!(c.call(RequestBody::Status).await.is_err());
        assert!(
            acc.await.unwrap().is_err(),
            "accept must keep waiting, never hand the foreign client out"
        );
    }

    #[tokio::test]
    async fn the_dacl_admits_only_the_current_user() {
        let name = unique_name();
        let l = PipeListener::bind(&name).unwrap();
        let sid = winsec::sid_to_string(&winsec::current_user_sid().unwrap()).unwrap();
        let sddl = l.security_sddl().unwrap();
        assert!(sddl.starts_with("D:P"), "protected DACL: {sddl}");
        assert_eq!(sddl.matches("(A;").count(), 1, "exactly one ACE: {sddl}");
        // SDDL abbreviates well-known SIDs: the built-in administrator account (RID 500, the CI
        // runner user) comes back as `LA`.
        let alias_ok = sid.ends_with("-500") && sddl.contains(";;;LA)");
        assert!(sddl.contains(&sid) || alias_ok, "{sddl}");
        for other in ["SY", "BA", "WD", "AU", "IU"] {
            assert!(
                !sddl.contains(&format!(";;;{other})")),
                "{other} must not be admitted: {sddl}"
            );
        }
    }

    #[test]
    fn pipe_name_embeds_the_sid() {
        let n = default_pipe_name().unwrap();
        assert!(n.starts_with(r"\\.\pipe\telefs-agent-S-1-"), "{n}");
    }
}
