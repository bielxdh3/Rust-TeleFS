#[cfg(windows)]
mod windows {
    use std::hash::{Hash, Hasher};
    use std::path::Path;
    use std::process::{Command, Stdio};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};
    use telefs_ipc::conn::{Handler, serve_connection};
    use telefs_ipc::pipe::PipeListener;
    use telefs_ipc::protocol::{ErrorBody, ErrorCode, Event, RequestBody, ResponseBody};
    use tokio::sync::broadcast;
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError};
    use windows_sys::Win32::System::Threading::CreateMutexW;

    struct ShutdownOnly {
        requested: Arc<AtomicBool>,
        events: broadcast::Sender<Event>,
    }

    impl Handler for ShutdownOnly {
        async fn handle(&self, body: RequestBody) -> Result<ResponseBody, ErrorBody> {
            match body {
                RequestBody::Shutdown => {
                    self.requested.store(true, Ordering::SeqCst);
                    Ok(ResponseBody::Ack)
                }
                _ => Err(ErrorBody::new(
                    ErrorCode::Unsupported,
                    "only shutdown is supported",
                )),
            }
        }

        fn subscribe(&self) -> broadcast::Receiver<Event> {
            self.events.subscribe()
        }
    }

    struct DrainingShutdown {
        first_request: AtomicBool,
        acknowledged: Arc<AtomicBool>,
        events: broadcast::Sender<Event>,
    }

    impl Handler for DrainingShutdown {
        async fn handle(&self, body: RequestBody) -> Result<ResponseBody, ErrorBody> {
            match body {
                RequestBody::Shutdown if self.first_request.swap(false, Ordering::SeqCst) => {
                    Err(ErrorBody::new(
                        ErrorCode::Conflict,
                        "Edits that are not uploaded yet exist only in memory.",
                    ))
                }
                RequestBody::Shutdown => {
                    tokio::time::sleep(Duration::from_secs(6)).await;
                    self.acknowledged.store(true, Ordering::SeqCst);
                    Ok(ResponseBody::Ack)
                }
                _ => Err(ErrorBody::new(
                    ErrorCode::Unsupported,
                    "only shutdown is supported",
                )),
            }
        }

        fn subscribe(&self) -> broadcast::Receiver<Event> {
            self.events.subscribe()
        }
    }

    struct AgentMutexGuard(isize);

    impl Drop for AgentMutexGuard {
        fn drop(&mut self) {
            // SAFETY: this test guard owns the mutex handle.
            unsafe { CloseHandle(self.0 as _) };
        }
    }

    fn hold_agent_mutex(root: &Path) -> AgentMutexGuard {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        root.to_string_lossy().to_lowercase().hash(&mut hasher);
        let name: Vec<u16> = format!("Local\\TeleFS-Agent-{:016x}", hasher.finish())
            .encode_utf16()
            .chain(Some(0))
            .collect();
        // SAFETY: the mutex name is valid and NUL-terminated.
        let mutex = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
        assert!(!mutex.is_null(), "test agent mutex should be created");
        assert_ne!(
            unsafe { GetLastError() },
            ERROR_ALREADY_EXISTS,
            "the test data directory must not already be locked"
        );
        AgentMutexGuard(mutex as isize)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn shutdown_waits_past_the_old_deadline_for_a_live_agent() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("agent-data");
        std::fs::create_dir(&data_dir).unwrap();
        let agent_mutex = hold_agent_mutex(&data_dir);
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let pipe_name = format!(
            r"\\.\pipe\telefs-shutdown-test-{}-{nonce}",
            std::process::id()
        );
        let mut listener = PipeListener::bind(&pipe_name).unwrap();
        let requested = Arc::new(AtomicBool::new(false));
        let handler = Arc::new(ShutdownOnly {
            requested: requested.clone(),
            events: broadcast::channel(4).0,
        });
        let server = tokio::spawn(async move {
            let connection = listener.accept().await.unwrap();
            serve_connection(connection, handler).await;
        });

        let agent = env!("CARGO_BIN_EXE_telefs-agent");
        let mut child = Command::new(agent)
            .args(["--shutdown", "--pipe-name", &pipe_name])
            .env("TELEFS_DATA_DIR", data_dir.as_os_str())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();

        let request_received = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if requested.load(Ordering::SeqCst) {
                    return true;
                }
                if child.try_wait().unwrap().is_some() {
                    return false;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap_or(false);
        if !request_received {
            drop(agent_mutex);
            let status = child.wait().unwrap();
            panic!("shutdown command did not request agent shutdown (exit: {status})");
        }

        tokio::time::sleep(Duration::from_secs(31)).await;
        let returned_before_agent_exit = child.try_wait().unwrap().is_some();
        drop(agent_mutex);
        let status = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(status) = child.try_wait().unwrap() {
                    return status;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("shutdown command should finish once the agent exits");

        assert!(
            !returned_before_agent_exit,
            "--shutdown must not time out while a live agent is still draining"
        );
        assert!(status.success(), "shutdown command failed with {status}");
        server.await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn shutdown_retries_while_uploads_drain_and_waits_for_a_slow_ack() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("agent-data");
        std::fs::create_dir(&data_dir).unwrap();
        let agent_mutex = hold_agent_mutex(&data_dir);
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let pipe_name = format!(
            r"\\.\pipe\telefs-shutdown-retry-{}-{nonce}",
            std::process::id()
        );
        let mut listener = PipeListener::bind(&pipe_name).unwrap();
        let acknowledged = Arc::new(AtomicBool::new(false));
        let handler = Arc::new(DrainingShutdown {
            first_request: AtomicBool::new(true),
            acknowledged: acknowledged.clone(),
            events: broadcast::channel(4).0,
        });
        let server = tokio::spawn(async move {
            let connection = listener.accept().await.unwrap();
            serve_connection(connection, handler).await;
        });

        let agent = env!("CARGO_BIN_EXE_telefs-agent");
        let mut child = Command::new(agent)
            .args(["--shutdown", "--pipe-name", &pipe_name])
            .env("TELEFS_DATA_DIR", data_dir.as_os_str())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();

        let acknowledged_in_time = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if acknowledged.load(Ordering::SeqCst) {
                    return true;
                }
                if child.try_wait().unwrap().is_some() {
                    return false;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap_or(false);
        if !acknowledged_in_time {
            drop(agent_mutex);
            let status = child.wait().unwrap();
            panic!("shutdown must retry while uploads drain and wait for its ACK (exit: {status})");
        }
        assert!(
            child.try_wait().unwrap().is_none(),
            "the shutdown command must wait for the agent process after its ACK"
        );

        drop(agent_mutex);
        let status = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(status) = child.try_wait().unwrap() {
                    return status;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("shutdown command should finish after the agent exits");
        assert!(status.success(), "shutdown command failed with {status}");
        server.await.unwrap();
    }
}
