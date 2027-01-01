//! The real [`Backend`]: a background thread with its own small Tokio runtime that talks to the
//! agent over `telefs-ipc`.
//!
//! - One connection is subscribed to events and only reads them (reading a frame is not
//!   cancel-safe, so it is never raced against anything else).
//! - Requests run on a small pool of other connections, each request in its own task, so a slow
//!   mount never holds back a status query.
//! - When the agent is unreachable it retries with a capped backoff and answers requests at once
//!   with a transport error, so the window never waits on a dead pipe.
//!
//! The window is woken through `wake` whenever something arrives: no polling on the UI thread.

use crate::backend::{Backend, Incoming, ReplyError, Tag};
use std::future::Future;
use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use telefs_ipc::conn::{Client, ClientError};
use telefs_ipc::protocol::{RequestBody, ResponseBody, UPDATE_CHECK_BUDGET, UPDATE_PREPARE_BUDGET};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc;
use tokio::task::JoinSet;

/// First retry delay after the agent could not be reached; doubles up to [`MAX_BACKOFF`].
pub const MIN_BACKOFF: Duration = Duration::from_millis(250);
pub const MAX_BACKOFF: Duration = Duration::from_secs(4);
const INITIAL_SUBSCRIBE_TIMEOUT: Duration = Duration::from_secs(2);
/// Idle request connections kept open.
const POOL: usize = 4;
#[cfg(test)]
const REQUEST_TIMEOUT: Duration = Duration::from_secs(2);
#[cfg(not(test))]
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// For work that waits on Telegram: listing chats or a chat's files sits out FLOOD_WAIT (the agent
/// stops at eight minutes), and catalog transfers take as long as the connection needs.
const LISTING_TIMEOUT: Duration = Duration::from_secs(10 * 60);

fn request_timeout(body: &RequestBody) -> Duration {
    match body {
        RequestBody::ListImportedChatDocuments { .. }
        | RequestBody::ListAvailableChats
        | RequestBody::ImportChat { .. }
        | RequestBody::SetFolderChannel { .. }
        | RequestBody::AddDrive(_)
        | RequestBody::Mount { .. }
        | RequestBody::SnapshotNow { .. }
        | RequestBody::GetRecovery { .. }
        | RequestBody::SetRecovery { .. }
        | RequestBody::RecoverDrive { .. }
        | RequestBody::RemovePassword { .. }
        | RequestBody::RestoreCatalog { .. } => LISTING_TIMEOUT,
        RequestBody::CheckForUpdates => UPDATE_CHECK_BUDGET + Duration::from_secs(30),
        RequestBody::PrepareUpdate { .. } => UPDATE_PREPARE_BUDGET + Duration::from_secs(30),
        _ => REQUEST_TIMEOUT,
    }
}

/// Opens a byte stream to the agent.
pub trait Connector: Send + Sync + 'static {
    type Stream: AsyncRead + AsyncWrite + Unpin + Send + 'static;
    fn connect(&self) -> impl Future<Output = io::Result<Self::Stream>> + Send;
    /// Why the agent last failed to start, when it left a reason.
    fn start_error(&self) -> Option<telefs_ipc::start_error::StartError> {
        None
    }
}

/// The agent's per-user named pipe.
#[cfg(windows)]
pub struct PipeConnector {
    pub name: String,
}

#[cfg(windows)]
impl Connector for PipeConnector {
    type Stream = telefs_ipc::pipe::PipeClient;

    fn connect(&self) -> impl Future<Output = io::Result<Self::Stream>> + Send {
        telefs_ipc::pipe::connect(&self.name)
    }

    fn start_error(&self) -> Option<telefs_ipc::start_error::StartError> {
        crate::start_error::load()
    }
}

/// Called after every message the worker queues for the window.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

enum Cmd {
    Request(Tag, RequestBody),
    RetryNow,
}

#[derive(Clone)]
struct Out {
    tx: std::sync::mpsc::Sender<Incoming>,
    wake: Waker,
}

impl Out {
    fn send(&self, m: Incoming) {
        if self.tx.send(m).is_ok() {
            (self.wake)();
        }
    }
}

pub struct WorkerBackend {
    cmds: mpsc::UnboundedSender<Cmd>,
    inbox: std::sync::mpsc::Receiver<Incoming>,
}

impl WorkerBackend {
    /// Start the worker thread. It ends when the backend is dropped.
    pub fn spawn<C: Connector>(connector: C, wake: Waker) -> io::Result<Self> {
        let (cmds, cmd_rx) = mpsc::unbounded_channel();
        let (tx, inbox) = std::sync::mpsc::channel();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        std::thread::Builder::new()
            .name("telefs-ipc".into())
            .spawn(move || rt.block_on(run(Arc::new(connector), cmd_rx, Out { tx, wake })))?;
        Ok(Self { cmds, inbox })
    }

    /// Skip the rest of the current backoff and try to reach the agent now.
    pub fn retry_now(&self) {
        let _ = self.cmds.send(Cmd::RetryNow);
    }
}

impl Backend for WorkerBackend {
    fn send(&mut self, tag: Tag, body: RequestBody) {
        let _ = self.cmds.send(Cmd::Request(tag, body));
    }

    fn drain(&mut self) -> Vec<Incoming> {
        self.inbox.try_iter().collect()
    }
}

enum End {
    /// The window went away.
    Closed,
    /// The agent went away.
    Lost(String),
}

async fn run<C: Connector>(c: Arc<C>, mut cmds: mpsc::UnboundedReceiver<Cmd>, out: Out) {
    let mut backoff = MIN_BACKOFF;
    let mut requests = JoinSet::new();
    loop {
        match open(&*c).await {
            Ok((events, first)) => {
                backoff = MIN_BACKOFF;
                out.send(Incoming::Connected);
                let (end, pending) =
                    session(c.clone(), events, first, &mut cmds, &out, requests).await;
                requests = pending;
                match end {
                    End::Closed => {
                        cancel_requests(&mut requests).await;
                        return;
                    }
                    End::Lost(reason) => out.send(Incoming::Disconnected { reason }),
                }
            }
            Err(e) => {
                if e.kind() == io::ErrorKind::NotFound {
                    out.send(Incoming::AgentStartError(c.start_error()));
                }
                out.send(Incoming::Disconnected {
                    reason: describe_connect_error(&e),
                });
            }
        }
        // Wait before the next attempt, failing requests right away meanwhile.
        let wait = tokio::time::sleep(backoff);
        tokio::pin!(wait);
        loop {
            tokio::select! {
                () = &mut wait => break,
                _ = requests.join_next(), if !requests.is_empty() => {}
                cmd = cmds.recv() => match cmd {
                    None => {
                        cancel_requests(&mut requests).await;
                        return;
                    }
                    Some(Cmd::RetryNow) => break,
                    Some(Cmd::Request(tag, _)) => out.send(Incoming::Reply {
                        tag,
                        result: Err(ReplyError::Transport(
                            "The TeleFS agent is not running.".into(),
                        )),
                    }),
                },
            }
        }
        backoff = (backoff * 2).min(MAX_BACKOFF);
    }
}

async fn cancel_requests(requests: &mut JoinSet<()>) {
    requests.abort_all();
    while requests.join_next().await.is_some() {}
}

/// An event connection (already subscribed) and a first request connection.
/// What the window tells the person when the agent cannot be reached. A missing pipe is the normal
/// "agent not running" case; the raw Windows text ("The system cannot find the file specified.
/// (os error 2)") is localised and meaningless to them.
fn describe_connect_error(error: &io::Error) -> String {
    if error.raw_os_error() == Some(231) {
        return "The TeleFS agent is starting. This window will connect automatically.".to_owned();
    }
    match error.kind() {
        io::ErrorKind::NotFound => "The TeleFS agent is not running.".to_owned(),
        _ => error.to_string(),
    }
}

async fn open<C: Connector>(c: &C) -> io::Result<(Client<C::Stream>, Client<C::Stream>)> {
    let mut events = Client::new(c.connect().await?);
    match tokio::time::timeout(
        INITIAL_SUBSCRIBE_TIMEOUT,
        events.call(RequestBody::Subscribe),
    )
    .await
    {
        Ok(Ok(ResponseBody::Subscribed)) => {}
        Ok(Ok(other)) => {
            return Err(io::Error::other(format!(
                "unexpected answer to subscribe: {other:?}"
            )));
        }
        Ok(Err(ClientError::Server(e))) => {
            return Err(io::Error::other(format!(
                "the agent refused: {}",
                e.message
            )));
        }
        Ok(Err(e)) => return Err(io::Error::other(e.to_string())),
        Err(_) => {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!(
                    "the agent did not answer the initial event subscription within {INITIAL_SUBSCRIBE_TIMEOUT:?}"
                ),
            ));
        }
    }
    let first = Client::new(c.connect().await?);
    Ok((events, first))
}

async fn session<C: Connector>(
    c: Arc<C>,
    mut events: Client<C::Stream>,
    first: Client<C::Stream>,
    cmds: &mut mpsc::UnboundedReceiver<Cmd>,
    out: &Out,
    mut requests: JoinSet<()>,
) -> (End, JoinSet<()>) {
    let pool = Arc::new(Mutex::new(vec![first]));
    let (lost_tx, mut lost) = mpsc::channel::<String>(1);
    let reader = {
        let out = out.clone();
        tokio::spawn(async move {
            loop {
                match events.next_event().await {
                    Ok(e) => out.send(Incoming::Event(e)),
                    Err(e) => {
                        let _ = lost_tx.send(e.to_string()).await;
                        return;
                    }
                }
            }
        })
    };
    let end = loop {
        tokio::select! {
            why = lost.recv() => break End::Lost(why.unwrap_or_else(|| "connection closed".into())),
            cmd = cmds.recv() => match cmd {
                None => break End::Closed,
                Some(Cmd::RetryNow) => {}
                Some(Cmd::Request(tag, body)) => {
                    requests.spawn(call(c.clone(), pool.clone(), tag, body, out.clone()));
                }
            },
            _ = requests.join_next(), if !requests.is_empty() => {}
        }
    };
    reader.abort();
    let _ = reader.await;
    (end, requests)
}

async fn call<C: Connector>(
    c: Arc<C>,
    pool: Arc<Mutex<Vec<Client<C::Stream>>>>,
    tag: Tag,
    body: RequestBody,
    out: Out,
) {
    let idle = pool.lock().unwrap_or_else(|p| p.into_inner()).pop();
    let client = match idle {
        Some(cl) => Ok(cl),
        None => c.connect().await.map(Client::new),
    };
    let give_back = |cl| {
        let mut p = pool.lock().unwrap_or_else(|p| p.into_inner());
        if p.len() < POOL {
            p.push(cl);
        }
    };
    let result = match client {
        Err(e) => Err(ReplyError::Transport(e.to_string())),
        Ok(mut cl) => match tokio::time::timeout(request_timeout(&body), cl.call(body)).await {
            Ok(Ok(b)) => {
                give_back(cl);
                Ok(b)
            }
            Ok(Err(ClientError::Server(e))) => {
                give_back(cl);
                Err(ReplyError::Server(e))
            }
            // Framing, transport, or timeout broke the request: do not reuse the connection.
            Ok(Err(e)) => Err(ReplyError::Transport(e.to_string())),
            Err(_) => Err(ReplyError::Transport("The agent request timed out.".into())),
        },
    };
    out.send(Incoming::Reply { tag, result });
}

#[cfg(test)]
mod start_error_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::FakeAgent;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Instant;
    use telefs_ipc::conn::serve_connection;
    use telefs_ipc::protocol::{
        AddDrive, AuthInfo, DriveOptions, ErrorCode, Event, PROTOCOL_VERSION, Response, Secret,
        ServerFrame,
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// Serves a fake agent over in-memory streams; the first `fail` attempts are refused.
    struct Duplex {
        agent: Arc<FakeAgent>,
        fail: AtomicUsize,
        attempts: AtomicUsize,
    }

    impl Duplex {
        fn new(agent: FakeAgent, fail: usize) -> Self {
            Self {
                agent: Arc::new(agent),
                fail: AtomicUsize::new(fail),
                attempts: AtomicUsize::new(0),
            }
        }
    }

    impl Connector for Duplex {
        type Stream = tokio::io::DuplexStream;

        fn connect(&self) -> impl Future<Output = io::Result<Self::Stream>> + Send {
            self.attempts.fetch_add(1, Ordering::SeqCst);
            let refuse = self
                .fail
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                .is_ok();
            let agent = self.agent.clone();
            async move {
                if refuse {
                    return Err(io::Error::new(io::ErrorKind::NotFound, "no agent"));
                }
                let (client, server) = tokio::io::duplex(1 << 20);
                tokio::spawn(serve_connection(server, agent));
                Ok(client)
            }
        }
    }

    struct SilentSubscribe {
        attempts: Arc<AtomicUsize>,
    }

    impl Connector for SilentSubscribe {
        type Stream = tokio::io::DuplexStream;

        fn connect(&self) -> impl Future<Output = io::Result<Self::Stream>> + Send {
            self.attempts.fetch_add(1, Ordering::SeqCst);
            async {
                let (client, server) = tokio::io::duplex(1 << 16);
                tokio::spawn(async move {
                    let _server = server;
                    std::future::pending::<()>().await;
                });
                Ok(client)
            }
        }
    }

    fn spawn(c: Duplex) -> WorkerBackend {
        WorkerBackend::spawn(c, Arc::new(|| {})).unwrap()
    }

    #[test]
    fn a_silent_initial_subscription_returns_to_reconnect_and_honors_retry_now() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let mut backend = WorkerBackend::spawn(
            SilentSubscribe {
                attempts: attempts.clone(),
            },
            Arc::new(|| {}),
        )
        .unwrap();

        let disconnected = wait_for(&mut backend, |messages| {
            messages
                .iter()
                .any(|message| matches!(message, Incoming::Disconnected { .. }))
        });
        assert!(
            !disconnected.contains(&Incoming::Connected),
            "a session is not connected until the initial subscription is acknowledged"
        );

        backend.send(41, RequestBody::Status);
        let got = wait_for(&mut backend, |messages| reply_of(messages, 41).is_some());
        assert!(matches!(
            reply_of(&got, 41),
            Some(Err(ReplyError::Transport(_)))
        ));

        let before_retry = attempts.load(Ordering::SeqCst);
        backend.retry_now();
        let started = Instant::now();
        while attempts.load(Ordering::SeqCst) == before_retry
            && started.elapsed() < Duration::from_secs(2)
        {
            let _ = backend.drain();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            attempts.load(Ordering::SeqCst) > before_retry,
            "RetryNow must interrupt reconnect backoff after a silent subscription"
        );
    }

    /// Collect messages until `done` says so (or fail after a few seconds).
    #[track_caller]
    fn wait_for(b: &mut WorkerBackend, done: impl Fn(&[Incoming]) -> bool) -> Vec<Incoming> {
        let start = Instant::now();
        let mut got = Vec::new();
        while start.elapsed() < Duration::from_secs(10) {
            got.extend(b.drain());
            if done(&got) {
                return got;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("timed out; got {got:?}");
    }

    fn reply_of(msgs: &[Incoming], tag: Tag) -> Option<&Result<ResponseBody, ReplyError>> {
        msgs.iter().find_map(|m| match m {
            Incoming::Reply { tag: t, result } if *t == tag => Some(result),
            _ => None,
        })
    }

    #[test]
    fn connects_then_answers_requests_with_their_tags() {
        let mut b = spawn(Duplex::new(FakeAgent::fresh(), 0));
        wait_for(&mut b, |m| m.contains(&Incoming::Connected));
        b.send(7, RequestBody::Status);
        b.send(8, RequestBody::ListDrives);
        let got = wait_for(&mut b, |m| {
            reply_of(m, 7).is_some() && reply_of(m, 8).is_some()
        });
        assert!(matches!(
            reply_of(&got, 7),
            Some(Ok(ResponseBody::Status(s))) if s.auth == AuthInfo::LoggedOut
        ));
        assert!(matches!(
            reply_of(&got, 8),
            Some(Ok(ResponseBody::Drives { drives })) if drives.is_empty()
        ));
    }

    #[test]
    fn server_errors_and_events_reach_the_model() {
        let mut b = spawn(Duplex::new(FakeAgent::fresh(), 0));
        wait_for(&mut b, |m| m.contains(&Incoming::Connected));
        b.send(
            1,
            RequestBody::Mount {
                drive: "nope".into(),
            },
        );
        let got = wait_for(&mut b, |m| reply_of(m, 1).is_some());
        assert!(matches!(
            reply_of(&got, 1),
            Some(Err(ReplyError::Server(e))) if e.code == ErrorCode::NotFound
        ));
        b.send(
            2,
            RequestBody::AuthRequestCode {
                phone: Secret::new("+5511987654321"),
            },
        );
        let got = wait_for(&mut b, |m| {
            m.contains(&Incoming::Event(Event::Auth(AuthInfo::CodeSent)))
        });
        assert!(reply_of(&got, 2).is_some() || !got.is_empty());
    }

    #[test]
    fn a_slow_request_does_not_hold_back_the_others() {
        let mut agent = FakeAgent::demo();
        agent.mount_delay = Duration::from_millis(600);
        let mut b = spawn(Duplex::new(agent, 0));
        wait_for(&mut b, |m| m.contains(&Incoming::Connected));
        b.send(
            1,
            RequestBody::Mount {
                drive: "archive".into(),
            },
        );
        b.send(2, RequestBody::Status);
        let got = wait_for(&mut b, |m| {
            reply_of(m, 1).is_some() && reply_of(m, 2).is_some()
        });
        let pos = |tag| {
            got.iter()
                .position(|m| matches!(m, Incoming::Reply { tag: t, .. } if *t == tag))
                .unwrap()
        };
        assert!(
            pos(2) < pos(1),
            "status answered before the slow mount: {got:?}"
        );
    }

    #[test]
    fn a_request_times_out_if_the_agent_accepts_but_never_answers() {
        let mut agent = FakeAgent::demo();
        agent.unmount_delay = Duration::from_secs(30);
        let mut b = spawn(Duplex::new(agent, 0));
        wait_for(&mut b, |messages| messages.contains(&Incoming::Connected));
        b.send(
            31,
            RequestBody::Unmount {
                drive: "archive".into(),
            },
        );

        let got = wait_for(&mut b, |messages| reply_of(messages, 31).is_some());
        assert!(matches!(
            reply_of(&got, 31),
            Some(Err(ReplyError::Transport(message))) if message.contains("timed out")
        ));
    }

    #[test]
    fn mounting_may_take_longer_than_an_ordinary_request() {
        // a first mount downloads the catalog snapshot
        let mut agent = FakeAgent::demo();
        agent.mount_delay = REQUEST_TIMEOUT + Duration::from_secs(1);
        let mut b = spawn(Duplex::new(agent, 0));
        wait_for(&mut b, |messages| messages.contains(&Incoming::Connected));
        b.send(
            36,
            RequestBody::Mount {
                drive: "archive".into(),
            },
        );

        let got = wait_for(&mut b, |messages| reply_of(messages, 36).is_some());
        assert!(
            !matches!(reply_of(&got, 36), Some(Err(ReplyError::Transport(_)))),
            "{:?}",
            reply_of(&got, 36)
        );
    }

    #[test]
    fn listing_a_chats_files_may_take_longer_than_an_ordinary_request() {
        // The agent walks the whole history and sits out FLOOD_WAIT; the window must wait for
        // the answer instead of giving up as it does for an ordinary request.
        let mut agent = FakeAgent::demo();
        agent.listing_delay = REQUEST_TIMEOUT + Duration::from_secs(1);
        let mut b = spawn(Duplex::new(agent, 0));
        wait_for(&mut b, |messages| messages.contains(&Incoming::Connected));
        b.send(
            32,
            RequestBody::ListImportedChatDocuments { chat_id: -1001 },
        );

        let got = wait_for(&mut b, |messages| reply_of(messages, 32).is_some());
        assert!(
            matches!(
                reply_of(&got, 32),
                Some(Err(ReplyError::Server(e))) if e.code == ErrorCode::NotFound
            ),
            "{:?}",
            reply_of(&got, 32)
        );
    }

    #[test]
    fn preparing_an_update_may_take_longer_than_an_ordinary_request() {
        let mut agent = FakeAgent::demo();
        agent.update_delay = REQUEST_TIMEOUT + Duration::from_secs(1);
        let mut b = spawn(Duplex::new(agent, 0));
        wait_for(&mut b, |messages| messages.contains(&Incoming::Connected));
        b.send(
            33,
            RequestBody::PrepareUpdate {
                version: "9.9.9".into(),
            },
        );

        let got = wait_for(&mut b, |messages| reply_of(messages, 33).is_some());
        assert!(
            matches!(
                reply_of(&got, 33),
                Some(Ok(ResponseBody::UpdatePrepared { .. }))
            ),
            "{:?}",
            reply_of(&got, 33)
        );
    }

    #[test]
    fn update_checks_and_chat_lists_may_take_longer_than_an_ordinary_request() {
        let mut agent = FakeAgent::demo();
        agent.update_delay = REQUEST_TIMEOUT + Duration::from_secs(1);
        agent.listing_delay = REQUEST_TIMEOUT + Duration::from_secs(1);
        let mut b = spawn(Duplex::new(agent, 0));
        wait_for(&mut b, |messages| messages.contains(&Incoming::Connected));
        b.send(34, RequestBody::CheckForUpdates);
        b.send(35, RequestBody::ListAvailableChats);

        let got = wait_for(&mut b, |messages| {
            reply_of(messages, 34).is_some() && reply_of(messages, 35).is_some()
        });
        assert!(
            matches!(reply_of(&got, 34), Some(Ok(ResponseBody::UpdateCheck(_)))),
            "{:?}",
            reply_of(&got, 34)
        );
        assert!(
            !matches!(reply_of(&got, 35), Some(Err(ReplyError::Transport(_)))),
            "{:?}",
            reply_of(&got, 35)
        );
    }

    #[test]
    fn requests_that_wait_on_telegram_outlive_the_ordinary_deadline() {
        let drive = || "archive".to_owned();
        for body in [
            RequestBody::ImportChat {
                chat_id: -1001,
                options: Default::default(),
            },
            RequestBody::SetFolderChannel {
                drive: drive(),
                folder: "/a".into(),
                chat_id: None,
            },
            RequestBody::SnapshotNow { drive: drive() },
            RequestBody::RestoreCatalog { drive: drive() },
            RequestBody::AddDrive(AddDrive {
                name: "a".into(),
                channel: None,
                options: DriveOptions {
                    mount_point: "X:".into(),
                    label: "a".into(),
                    cache_limit: 1,
                    read_cache: true,
                    cache_dir: None,
                    auto_mount: false,
                    cache_unlimited: false,
                    cache_retention: Default::default(),
                    size_bytes: 100 << 40,
                    preview_limit: 1_000_000_000,
                    write_buffer_mb: None,
                    remember_password: false,
                },
            }),
        ] {
            assert_eq!(request_timeout(&body), LISTING_TIMEOUT, "{body:?}");
        }
    }

    #[test]
    fn retries_until_the_agent_appears_and_fails_requests_meanwhile() {
        let mut b = spawn(Duplex::new(FakeAgent::fresh(), 2));
        let got = wait_for(&mut b, |m| {
            m.iter().any(|x| matches!(x, Incoming::Disconnected { .. }))
        });
        assert!(!got.contains(&Incoming::Connected));
        b.send(5, RequestBody::Status);
        let got = wait_for(&mut b, |m| reply_of(m, 5).is_some());
        assert!(matches!(
            reply_of(&got, 5),
            Some(Err(ReplyError::Transport(_)))
        ));
        b.retry_now();
        wait_for(&mut b, |m| m.contains(&Incoming::Connected));
        b.send(6, RequestBody::Status);
        let got = wait_for(&mut b, |m| reply_of(m, 6).is_some());
        assert!(matches!(reply_of(&got, 6), Some(Ok(_))));
    }

    #[test]
    fn the_worker_wakes_the_window_for_every_message() {
        let hits = Arc::new(AtomicUsize::new(0));
        let h = hits.clone();
        let mut b = WorkerBackend::spawn(
            Duplex::new(FakeAgent::fresh(), 0),
            Arc::new(move || {
                h.fetch_add(1, Ordering::SeqCst);
            }),
        )
        .unwrap();
        wait_for(&mut b, |m| m.contains(&Incoming::Connected));
        assert!(hits.load(Ordering::SeqCst) >= 1);
    }

    #[tokio::test]
    async fn a_lost_event_session_keeps_a_pending_restore_until_its_reply() {
        let (event_client, event_server) = tokio::io::duplex(1 << 16);
        let (request_client, mut request_server) = tokio::io::duplex(1 << 16);
        let (cmd_tx, mut cmds) = mpsc::unbounded_channel();
        let (tx, inbox) = std::sync::mpsc::channel();
        let out = Out {
            tx,
            wake: Arc::new(|| {}),
        };
        let connector = Arc::new(Duplex::new(FakeAgent::fresh(), 0));
        let session = tokio::spawn(async move {
            session(
                connector,
                Client::new(event_client),
                Client::new(request_client),
                &mut cmds,
                &out,
                JoinSet::new(),
            )
            .await
        });

        cmd_tx
            .send(Cmd::Request(
                1,
                RequestBody::RestoreCatalog {
                    drive: "archive".into(),
                },
            ))
            .unwrap();
        let mut frame_len = [0; 4];
        tokio::time::timeout(
            Duration::from_secs(1),
            request_server.read_exact(&mut frame_len),
        )
        .await
        .expect("request was not sent")
        .unwrap();
        let mut request_frame = vec![0; u32::from_le_bytes(frame_len) as usize];
        tokio::time::timeout(
            Duration::from_secs(1),
            request_server.read_exact(&mut request_frame),
        )
        .await
        .expect("request frame was incomplete")
        .unwrap();
        let request: telefs_ipc::protocol::Request =
            serde_json::from_slice(&request_frame).unwrap();
        assert_eq!(
            request.body,
            RequestBody::RestoreCatalog {
                drive: "archive".into(),
            }
        );

        drop(event_server);
        let (end, mut pending_requests) = tokio::time::timeout(Duration::from_secs(1), session)
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(end, End::Lost(_)));

        let response = serde_json::to_vec(&ServerFrame::Response(Response {
            v: PROTOCOL_VERSION,
            id: request.id,
            body: Ok(ResponseBody::Ack),
        }))
        .unwrap();
        let mut framed = (response.len() as u32).to_le_bytes().to_vec();
        framed.extend_from_slice(&response);
        tokio::time::timeout(Duration::from_secs(1), request_server.write_all(&framed))
            .await
            .expect("agent response write timed out")
            .expect("pending restore connection was closed with the event pipe");

        tokio::time::timeout(Duration::from_secs(1), pending_requests.join_next())
            .await
            .expect("request task did not finish after the agent replied")
            .expect("pending restore task disappeared")
            .unwrap();

        let reply = tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                match inbox.try_recv() {
                    Ok(message) => break message,
                    Err(std::sync::mpsc::TryRecvError::Empty) => tokio::task::yield_now().await,
                    Err(error) => panic!("worker inbox closed before the restore reply: {error}"),
                }
            }
        })
        .await
        .expect("worker did not forward the pending restore reply");
        assert!(matches!(
            reply,
            Incoming::Reply {
                tag: 1,
                result: Ok(ResponseBody::Ack)
            }
        ));
    }

    #[test]
    fn a_missing_agent_pipe_is_explained_in_plain_english() {
        let missing = io::Error::from_raw_os_error(2);
        assert_eq!(
            describe_connect_error(&missing),
            "The TeleFS agent is not running."
        );
        let other = io::Error::other("pipe closed");
        assert_eq!(describe_connect_error(&other), "pipe closed");
    }

    #[test]
    fn a_busy_agent_pipe_is_explained_as_starting() {
        let busy = io::Error::from_raw_os_error(231);
        assert_eq!(
            describe_connect_error(&busy),
            "The TeleFS agent is starting. This window will connect automatically."
        );
    }
}
