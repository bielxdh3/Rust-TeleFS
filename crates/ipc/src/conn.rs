//! Server loop and client over any byte stream (a named pipe in production, an in-memory duplex
//! stream in tests).

use crate::frame::{FrameError, MAX_FRAME, read_json, write_frame, write_json};
use crate::protocol::*;
use std::collections::VecDeque;
use std::future::Future;
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncWrite, split};
use tokio::sync::broadcast;

/// Frames a client may pipeline behind a long read-only request before the connection is closed.
const MAX_BACKLOG_FRAMES: usize = 16;

/// What the agent implements. `handle` receives only requests that passed version and field checks.
pub trait Handler: Send + Sync + 'static {
    fn handle(
        &self,
        body: RequestBody,
    ) -> impl Future<Output = Result<ResponseBody, ErrorBody>> + Send;
    fn subscribe(&self) -> broadcast::Receiver<Event>;
    /// Called once a `Shutdown` request has been prepared successfully, whether or not its reply
    /// reaches the client: the preparation is the transition, the reply only reports it.
    fn shutdown_prepared(&self) {}
}

/// Requests that only read, can take minutes, and are worth nothing once the client that asked
/// has gone.
fn ends_with_the_client(body: &RequestBody) -> bool {
    matches!(
        body,
        RequestBody::ListImportedChatDocuments { .. }
            | RequestBody::TestProxy { .. }
            | RequestBody::CheckTelegram
    )
}

fn reply(id: u64, body: Result<ResponseBody, ErrorBody>) -> ServerFrame {
    ServerFrame::Response(Response {
        v: PROTOCOL_VERSION,
        id,
        body,
    })
}

async fn write_response<W: AsyncWrite + Unpin>(
    wr: &mut W,
    id: u64,
    body: Result<ResponseBody, ErrorBody>,
) -> Result<(), FrameError> {
    let response = serde_json::to_vec(&reply(id, body))?;
    if response.len() > MAX_FRAME {
        return write_json(
            wr,
            &reply(
                id,
                Err(ErrorBody::new(
                    ErrorCode::TooLarge,
                    "response exceeds the IPC frame limit; request less data",
                )),
            ),
        )
        .await;
    }
    write_frame(wr, &response).await
}

/// Serve one connection until the peer leaves or sends something unframeable.
///
/// A reader task owns the read half (reading a frame is not cancel-safe) and hands parsed frames
/// over a channel; this loop only selects on cancel-safe receivers.
pub async fn serve_connection<H: Handler, S: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
    stream: S,
    handler: Arc<H>,
) {
    let (mut rd, mut wr) = split(stream);
    let (tx, mut rx) =
        tokio::sync::mpsc::channel::<Result<Option<serde_json::Value>, FrameError>>(8);
    let reader = tokio::spawn(async move {
        loop {
            let r = read_json::<serde_json::Value, _>(&mut rd).await;
            let stop = !matches!(r, Ok(Some(_)) | Err(FrameError::Json(_)));
            if tx.send(r).await.is_err() || stop {
                return;
            }
        }
    });
    let mut events: Option<broadcast::Receiver<Event>> = None;
    // Frames that arrived while a cancellable request was running.
    let mut backlog = VecDeque::new();
    loop {
        let ev = async {
            match events.as_mut() {
                Some(rx) => rx.recv().await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            e = ev => match e {
                Ok(e) => {
                    if write_json(&mut wr, &ServerFrame::Event(e)).await.is_err() {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(n)) => {
                    let notice = Event::Notice {
                        drive: None,
                        message: format!("{n} events were dropped because this client was too slow"),
                    };
                    if write_json(&mut wr, &ServerFrame::Event(notice)).await.is_err() {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Closed) => events = None,
            },
            incoming = async {
                match backlog.pop_front() {
                    Some(frame) => Some(frame),
                    None => rx.recv().await,
                }
            } => match incoming {
                None | Some(Ok(None)) => break,
                // Framing is lost after an oversized/truncated frame: close.
                Some(Err(FrameError::TooLarge(_) | FrameError::Truncated | FrameError::Io(_))) => break,
                Some(Err(FrameError::Json(e))) => {
                    let f = reply(0, Err(ErrorBody::new(ErrorCode::BadRequest, format!("malformed frame: {e}"))));
                    if write_json(&mut wr, &f).await.is_err() {
                        break;
                    }
                }
                Some(Ok(Some(value))) => {
                    let id = value.get("id").and_then(serde_json::Value::as_u64).unwrap_or(0);
                    let (out, shutdown_request) = match serde_json::from_value::<Request>(value) {
                        Err(e) => (
                            Err(ErrorBody::new(ErrorCode::BadRequest, format!("{UNREADABLE_REQUEST} {e}"))),
                            false,
                        ),
                        Ok(r) if r.v != PROTOCOL_VERSION => (
                            Err(ErrorBody::new(
                                ErrorCode::VersionMismatch,
                                format!("server speaks protocol {PROTOCOL_VERSION}, request used {}", r.v),
                            )),
                            false,
                        ),
                        Ok(r) => {
                            let shutdown = matches!(&r.body, RequestBody::Shutdown);
                            let out = match r.body.validate_for_wire() {
                                Err(m) => Err(ErrorBody::new(ErrorCode::BadRequest, m)),
                                Ok(()) if r.body == RequestBody::Subscribe => {
                                    events.get_or_insert_with(|| handler.subscribe());
                                    Ok(ResponseBody::Subscribed)
                                }
                                Ok(()) if ends_with_the_client(&r.body) => {
                                    // Read-only and slow: nobody is waiting once the client
                                    // is gone, so stop the work instead of finishing it.
                                    let mut work = std::pin::pin!(handler.handle(r.body));
                                    let finished = loop {
                                        tokio::select! {
                                            out = &mut work => break Some(out),
                                            next = rx.recv() => match next {
                                                None
                                                | Some(Ok(None))
                                                | Some(Err(
                                                    FrameError::TooLarge(_)
                                                    | FrameError::Truncated
                                                    | FrameError::Io(_),
                                                )) => break None,
                                                Some(frame) if backlog.len() < MAX_BACKLOG_FRAMES => {
                                                    backlog.push_back(frame);
                                                }
                                                // More pipelined frames than the cap: nothing
                                                // sensible waits behind this listing any more, so
                                                // it stops and the connection closes.
                                                Some(_) => break None,
                                            },
                                        }
                                    };
                                    let Some(out) = finished else { break };
                                    out
                                }
                                Ok(()) => handler.handle(r.body).await,
                            };
                            (out, shutdown)
                        }
                    };
                    let shutdown_prepared = shutdown_request && out.is_ok();
                    // The reply is best effort: a client that already gave up must not leave
                    // the agent running after its drives were stopped.
                    let replied = write_response(&mut wr, id, out).await;
                    if shutdown_prepared {
                        handler.shutdown_prepared();
                    }
                    if replied.is_err() {
                        break;
                    }
                }
            },
        }
    }
    reader.abort();
}

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error(transparent)]
    Frame(#[from] FrameError),
    #[error("the server closed the connection")]
    Closed,
    #[error("{0:?}")]
    Server(ErrorBody),
}

/// Request/response client. Events that arrive while waiting for a response are queued.
pub struct Client<S> {
    rd: tokio::io::ReadHalf<S>,
    wr: tokio::io::WriteHalf<S>,
    next_id: u64,
    events: VecDeque<Event>,
}

impl<S: AsyncRead + AsyncWrite + Unpin> Client<S> {
    pub fn new(stream: S) -> Self {
        let (rd, wr) = split(stream);
        Self {
            rd,
            wr,
            next_id: 1,
            events: VecDeque::new(),
        }
    }

    pub async fn call(&mut self, body: RequestBody) -> Result<ResponseBody, ClientError> {
        let id = self.next_id;
        self.next_id += 1;
        write_json(
            &mut self.wr,
            &Request {
                v: PROTOCOL_VERSION,
                id,
                body,
            },
        )
        .await?;
        loop {
            match read_json::<ServerFrame, _>(&mut self.rd).await? {
                None => return Err(ClientError::Closed),
                Some(ServerFrame::Event(e)) => self.events.push_back(e),
                Some(ServerFrame::Response(r)) if r.id == id || r.id == 0 => {
                    return r.body.map_err(ClientError::Server);
                }
                Some(ServerFrame::Response(_)) => {}
            }
        }
    }

    /// Next event, from the queue or the wire.
    pub async fn next_event(&mut self) -> Result<Event, ClientError> {
        if let Some(e) = self.events.pop_front() {
            return Ok(e);
        }
        loop {
            match read_json::<ServerFrame, _>(&mut self.rd).await? {
                None => return Err(ClientError::Closed),
                Some(ServerFrame::Event(e)) => return Ok(e),
                Some(ServerFrame::Response(_)) => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::duplex;

    struct Echo(broadcast::Sender<Event>);

    impl Handler for Echo {
        async fn handle(&self, body: RequestBody) -> Result<ResponseBody, ErrorBody> {
            match body {
                RequestBody::Status => Ok(ResponseBody::Ack),
                RequestBody::Shutdown => Err(ErrorBody::new(ErrorCode::Unsupported, "no")),
                RequestBody::AuthRequestCode { .. } => {
                    let _ = self.0.send(Event::Notice {
                        drive: None,
                        message: "code requested".into(),
                    });
                    Ok(ResponseBody::Ack)
                }
                _ => Ok(ResponseBody::Logs { lines: vec![] }),
            }
        }

        fn subscribe(&self) -> broadcast::Receiver<Event> {
            self.0.subscribe()
        }
    }

    struct OversizedDiagnostics(broadcast::Sender<Event>);

    impl Handler for OversizedDiagnostics {
        async fn handle(&self, body: RequestBody) -> Result<ResponseBody, ErrorBody> {
            match body {
                RequestBody::Diagnostics { .. } => Ok(ResponseBody::Logs {
                    lines: vec!["x".repeat(crate::frame::MAX_FRAME * 2)],
                }),
                RequestBody::Status => Ok(ResponseBody::Ack),
                _ => Ok(ResponseBody::Ack),
            }
        }

        fn subscribe(&self) -> broadcast::Receiver<Event> {
            self.0.subscribe()
        }
    }

    fn pair() -> (
        Client<tokio::io::DuplexStream>,
        Arc<Echo>,
        tokio::task::JoinHandle<()>,
    ) {
        let (c, s) = duplex(1 << 20);
        let h = Arc::new(Echo(broadcast::channel(16).0));
        let task = tokio::spawn(serve_connection(s, h.clone()));
        (Client::new(c), h, task)
    }

    #[tokio::test]
    async fn request_response_and_server_errors() {
        let (mut c, _h, _t) = pair();
        assert_eq!(
            c.call(RequestBody::Status).await.unwrap(),
            ResponseBody::Ack
        );
        match c.call(RequestBody::Shutdown).await {
            Err(ClientError::Server(e)) => assert_eq!(e.code, ErrorCode::Unsupported),
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn oversized_diagnostics_return_a_structured_error_without_closing() {
        let (client, server) = duplex(crate::frame::MAX_FRAME * 2 + 16);
        let (events, _) = broadcast::channel(4);
        let task = tokio::spawn(serve_connection(
            server,
            Arc::new(OversizedDiagnostics(events)),
        ));
        let mut client = Client::new(client);

        match client
            .call(RequestBody::Diagnostics {
                max_lines: 1000,
                cleared: Vec::new(),
            })
            .await
        {
            Err(ClientError::Server(error)) => assert_eq!(error.code, ErrorCode::TooLarge),
            other => panic!("expected a structured size error, got {other:?}"),
        }
        assert_eq!(
            client.call(RequestBody::Status).await.unwrap(),
            ResponseBody::Ack
        );
        task.abort();
    }

    #[tokio::test]
    async fn invalid_fields_are_refused_before_the_handler() {
        let (mut c, _h, _t) = pair();
        match c
            .call(RequestBody::Mount {
                drive: "NOT VALID".into(),
            })
            .await
        {
            Err(ClientError::Server(e)) => assert_eq!(e.code, ErrorCode::BadRequest),
            other => panic!("{other:?}"),
        }
        match c
            .call(RequestBody::AuthSubmitPassword {
                password: Secret::new("x".repeat(MAX_SECRET + 1)),
            })
            .await
        {
            Err(ClientError::Server(e)) => assert_eq!(e.code, ErrorCode::BadRequest),
            other => panic!("{other:?}"),
        }
        // the connection is still usable
        assert_eq!(
            c.call(RequestBody::Status).await.unwrap(),
            ResponseBody::Ack
        );
    }

    struct CallCounter {
        calls: Arc<std::sync::atomic::AtomicUsize>,
        events: broadcast::Sender<Event>,
    }

    impl Handler for CallCounter {
        async fn handle(&self, _body: RequestBody) -> Result<ResponseBody, ErrorBody> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(ResponseBody::Ack)
        }

        fn subscribe(&self) -> broadcast::Receiver<Event> {
            self.events.subscribe()
        }
    }

    #[tokio::test]
    async fn path_only_upload_cancel_is_rejected_before_the_handler() {
        let (client_stream, server_stream) = duplex(1 << 16);
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let handler = Arc::new(CallCounter {
            calls: calls.clone(),
            events: broadcast::channel(4).0,
        });
        let server = tokio::spawn(serve_connection(server_stream, handler));
        let mut client = Client::new(client_stream);

        match client
            .call(RequestBody::CancelUpload {
                drive: "d1".into(),
                path: "/same.iso".into(),
            })
            .await
        {
            Err(ClientError::Server(error)) => assert_eq!(error.code, ErrorCode::BadRequest),
            other => panic!("expected a rejected path-only cancel, got {other:?}"),
        }
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
        server.abort();
        let _ = server.await;
    }

    #[tokio::test]
    async fn wrong_version_and_garbage_json() {
        let (c, s) = duplex(1 << 16);
        let h = Arc::new(Echo(broadcast::channel(4).0));
        tokio::spawn(serve_connection(s, h));
        let (mut rd, mut wr) = split(c);
        crate::frame::write_json(
            &mut wr,
            &serde_json::json!({"v": 99, "id": 5, "body": {"type": "status"}}),
        )
        .await
        .unwrap();
        let ServerFrame::Response(r) = read_json::<ServerFrame, _>(&mut rd).await.unwrap().unwrap()
        else {
            panic!()
        };
        assert_eq!(r.id, 5);
        assert_eq!(r.body.unwrap_err().code, ErrorCode::VersionMismatch);
        crate::frame::write_frame(&mut wr, b"{garbage")
            .await
            .unwrap();
        let ServerFrame::Response(r) = read_json::<ServerFrame, _>(&mut rd).await.unwrap().unwrap()
        else {
            panic!()
        };
        assert_eq!(r.body.unwrap_err().code, ErrorCode::BadRequest);
    }

    /// A window newer than its agent gets an answer, and keeps its connection.
    #[tokio::test]
    async fn an_unknown_request_is_refused_with_its_id_and_the_connection_stays() {
        let (c, s) = duplex(1 << 16);
        let h = Arc::new(Echo(broadcast::channel(4).0));
        tokio::spawn(serve_connection(s, h));
        let (mut rd, mut wr) = split(c);
        for (id, kind) in [(7, "a_request_of_a_later_release"), (8, "status")] {
            crate::frame::write_json(
                &mut wr,
                &serde_json::json!({"v": PROTOCOL_VERSION, "id": id, "body": {"type": kind}}),
            )
            .await
            .unwrap();
            let ServerFrame::Response(r) =
                read_json::<ServerFrame, _>(&mut rd).await.unwrap().unwrap()
            else {
                panic!()
            };
            assert_eq!(r.id, id);
            assert_eq!(
                r.body.map_err(|e| e.code),
                if id == 7 {
                    Err(ErrorCode::BadRequest)
                } else {
                    Ok(ResponseBody::Ack)
                }
            );
        }
    }

    #[tokio::test]
    async fn oversized_frame_closes_the_connection() {
        let (c, s) = duplex(64);
        let h = Arc::new(Echo(broadcast::channel(4).0));
        let task = tokio::spawn(serve_connection(s, h));
        let (_rd, mut wr) = split(c);
        use tokio::io::AsyncWriteExt;
        wr.write_all(&u32::MAX.to_le_bytes()).await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), task)
            .await
            .unwrap()
            .unwrap();
    }

    /// Never answers a file listing; records when its work is dropped.
    struct Hangs {
        events: broadcast::Sender<Event>,
        started: Arc<tokio::sync::Notify>,
        dropped: Arc<std::sync::atomic::AtomicBool>,
    }

    struct SetOnDrop(Arc<std::sync::atomic::AtomicBool>);

    impl Drop for SetOnDrop {
        fn drop(&mut self) {
            self.0.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    impl Handler for Hangs {
        async fn handle(&self, body: RequestBody) -> Result<ResponseBody, ErrorBody> {
            match body {
                RequestBody::ListImportedChatDocuments { .. } => {
                    let _guard = SetOnDrop(self.dropped.clone());
                    self.started.notify_one();
                    std::future::pending().await
                }
                _ => Ok(ResponseBody::Ack),
            }
        }

        fn subscribe(&self) -> broadcast::Receiver<Event> {
            self.events.subscribe()
        }
    }

    #[tokio::test]
    async fn a_file_listing_stops_when_the_window_gives_up_on_it() {
        // The window drops its connection when a listing times out; walking the whole chat
        // history for nobody would only feed Telegram's flood limits and the next click's wait.
        let (c, s) = duplex(1 << 16);
        let started = Arc::new(tokio::sync::Notify::new());
        let dropped = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let handler = Arc::new(Hangs {
            events: broadcast::channel(4).0,
            started: started.clone(),
            dropped: dropped.clone(),
        });
        let server = tokio::spawn(serve_connection(s, handler));
        let mut client = Client::new(c);
        let call = tokio::spawn(async move {
            let _ = client
                .call(RequestBody::ListImportedChatDocuments { chat_id: -1001 })
                .await;
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), started.notified())
            .await
            .unwrap();
        assert!(!dropped.load(std::sync::atomic::Ordering::SeqCst));

        call.abort();
        let _ = call.await;
        tokio::time::timeout(std::time::Duration::from_secs(5), server)
            .await
            .expect("the server kept serving a connection nobody was on")
            .unwrap();
        assert!(dropped.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[tokio::test]
    async fn a_pipelined_flood_during_a_listing_closes_the_connection() {
        // A client that keeps pipelining frames behind a slow listing must not grow the server's
        // backlog without limit: past the cap the listing is dropped and the connection closed.
        let (c, s) = duplex(1 << 20);
        let started = Arc::new(tokio::sync::Notify::new());
        let dropped = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let handler = Arc::new(Hangs {
            events: broadcast::channel(4).0,
            started: started.clone(),
            dropped: dropped.clone(),
        });
        let server = tokio::spawn(serve_connection(s, handler));
        let (rd, mut wr) = split(c);
        crate::frame::write_json(
            &mut wr,
            &Request {
                v: PROTOCOL_VERSION,
                id: 1,
                body: RequestBody::ListImportedChatDocuments { chat_id: -1001 },
            },
        )
        .await
        .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), started.notified())
            .await
            .unwrap();
        for id in 2..(2 + 4 * MAX_BACKLOG_FRAMES as u64) {
            // once the server has closed the connection, the rest of the flood is refused
            let sent = crate::frame::write_json(
                &mut wr,
                &Request {
                    v: PROTOCOL_VERSION,
                    id,
                    body: RequestBody::Status,
                },
            )
            .await;
            if sent.is_err() {
                break;
            }
        }
        tokio::time::timeout(std::time::Duration::from_secs(5), server)
            .await
            .expect("the server kept buffering a flood it could not answer")
            .unwrap();
        assert!(dropped.load(std::sync::atomic::Ordering::SeqCst));
        drop(rd);
    }

    struct ShutdownRecorder {
        events: broadcast::Sender<Event>,
        prepared: Arc<std::sync::atomic::AtomicBool>,
    }

    impl Handler for ShutdownRecorder {
        async fn handle(&self, _body: RequestBody) -> Result<ResponseBody, ErrorBody> {
            Ok(ResponseBody::Ack)
        }

        fn subscribe(&self) -> broadcast::Receiver<Event> {
            self.events.subscribe()
        }

        fn shutdown_prepared(&self) {
            self.prepared
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    #[tokio::test]
    async fn a_shutdown_is_prepared_even_when_its_reply_cannot_be_delivered() {
        // The CLI gives up after 5 s and closes the pipe; the drives are already down by then,
        // so the agent must still leave the serve loop instead of staying up without them.
        let (c, s) = duplex(1 << 16);
        let prepared = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let handler = Arc::new(ShutdownRecorder {
            events: broadcast::channel(4).0,
            prepared: prepared.clone(),
        });
        let server = tokio::spawn(serve_connection(s, handler));
        let (rd, mut wr) = split(c);
        crate::frame::write_json(
            &mut wr,
            &Request {
                v: PROTOCOL_VERSION,
                id: 1,
                body: RequestBody::Shutdown,
            },
        )
        .await
        .unwrap();
        drop(rd);
        drop(wr);
        tokio::time::timeout(std::time::Duration::from_secs(5), server)
            .await
            .expect("the agent stayed in its serve loop after a shutdown it had prepared")
            .unwrap();
        assert!(prepared.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[tokio::test]
    async fn events_reach_subscribers_only() {
        let (mut sub, h, _t) = pair();
        assert_eq!(
            sub.call(RequestBody::Subscribe).await.unwrap(),
            ResponseBody::Subscribed
        );
        let (c2, s2) = duplex(1 << 16);
        tokio::spawn(serve_connection(s2, h.clone()));
        let mut other = Client::new(c2);
        other
            .call(RequestBody::AuthRequestCode {
                phone: Secret::new("+1"),
            })
            .await
            .unwrap();
        let e = tokio::time::timeout(std::time::Duration::from_secs(5), sub.next_event())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            e,
            Event::Notice {
                drive: None,
                message: "code requested".into()
            }
        );
        // the non-subscriber got nothing queued
        assert!(other.events.is_empty());
    }
}
