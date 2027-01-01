//! `telefs-agent.exe`: the per-user background process.
//!
//! Usage: `telefs-agent [--data-dir DIR] [--pipe-name NAME]`, `--shutdown`, `--set-creds` (reads api_id and
//! api_hash from two stdin lines and stores them with DPAPI).

#[cfg(not(windows))]
fn main() {
    eprintln!("telefs-agent runs on Windows only");
    std::process::exit(1);
}

#[cfg(windows)]
fn main() {
    std::process::exit(app::run());
}

#[cfg(windows)]
mod app {
    use std::future::Future;
    use std::io;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Duration;
    use telefs_agent::config::Paths;
    use telefs_agent::mounter::WinFspMounter;
    use telefs_agent::{Agent, AgentDeps, Timings, logging};
    use telefs_ipc::conn::{Client, ClientError, Handler, serve_connection};
    use telefs_ipc::pipe::{PipeListener, connect, default_pipe_name};
    use telefs_ipc::protocol::{ErrorCode, RequestBody, ResponseBody};
    use telefs_ipc::start_error::{self, StartError};
    use telefs_telegram::grammers_impl::{GrammersTransport, MemSession};
    use telefs_telegram::secrets::{ApiCreds, DpapiFileStore, SecretStore};
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, GetLastError,
    };
    use windows_sys::Win32::System::Threading::CreateMutexW;

    const ENTROPY: &[u8] = b"telefs-agent-v1";

    fn spawn_agent_service<H, F>(
        mut listener: PipeListener,
        handler: Arc<H>,
        startup: F,
    ) -> (tokio::task::JoinHandle<()>, tokio::task::JoinHandle<()>)
    where
        H: Handler,
        F: Future<Output = ()> + Send + 'static,
    {
        let serving = tokio::spawn(async move {
            loop {
                match listener.accept().await {
                    Ok(conn) => {
                        tokio::spawn(serve_connection(conn, handler.clone()));
                    }
                    Err(e) => {
                        tracing::warn!("accept failed: {e}");
                        tokio::time::sleep(Duration::from_millis(200)).await;
                    }
                }
            }
        });
        let startup = tokio::spawn(startup);
        (serving, startup)
    }

    struct Args {
        data_dir: Option<PathBuf>,
        pipe_name: Option<String>,
        shutdown: bool,
        set_creds: bool,
    }

    fn parse() -> Result<Args, String> {
        parse_args(std::env::args().skip(1))
    }

    fn parse_args(args: impl Iterator<Item = String>) -> Result<Args, String> {
        let mut a = Args {
            data_dir: None,
            pipe_name: None,
            shutdown: false,
            set_creds: false,
        };
        let mut it = args;
        while let Some(k) = it.next() {
            match k.as_str() {
                "--data-dir" => {
                    a.data_dir = Some(it.next().ok_or("--data-dir needs a value")?.into())
                }
                "--pipe-name" => a.pipe_name = Some(it.next().ok_or("--pipe-name needs a value")?),
                "--shutdown" => a.shutdown = true,
                "--set-creds" => a.set_creds = true,
                other => return Err(format!("unknown argument {other}")),
            }
        }
        if a.shutdown && a.set_creds {
            return Err("--shutdown cannot be combined with other commands".into());
        }
        Ok(a)
    }

    struct AgentMutex(isize);

    impl Drop for AgentMutex {
        fn drop(&mut self) {
            // SAFETY: `single_instance` stores the owned mutex handle here.
            unsafe {
                CloseHandle(self.0 as _);
            }
        }
    }

    /// Named mutex, one per user session and data directory. Returns the handle to keep alive.
    fn single_instance(root: &std::path::Path) -> Option<AgentMutex> {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        root.to_string_lossy().to_lowercase().hash(&mut h);
        let name: Vec<u16> = format!("Local\\TeleFS-Agent-{:016x}", h.finish())
            .encode_utf16()
            .chain(Some(0))
            .collect();
        // SAFETY: valid NUL-terminated name, default security attributes.
        unsafe {
            let m = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
            if m.is_null() {
                return None;
            }
            if GetLastError() == ERROR_ALREADY_EXISTS {
                CloseHandle(m);
                return None;
            }
            Some(AgentMutex(m as isize))
        }
    }

    /// Leaves the reason in a file the window can show (nobody sees stderr). Never put secrets in
    /// `detail`.
    fn record(root: &std::path::Path, code: &str, detail: impl std::fmt::Display) {
        let _ = start_error::write(root, &StartError::new(code, detail.to_string()));
    }

    pub fn run() -> i32 {
        let args = match parse() {
            Ok(a) => a,
            Err(e) => {
                eprintln!("{e}");
                return 2;
            }
        };
        if args.shutdown {
            return run_shutdown(args);
        }
        let Some(paths) = Paths::resolve(args.data_dir) else {
            eprintln!("cannot determine the data directory (set --data-dir or APPDATA)");
            return 2;
        };
        let secrets: Arc<dyn SecretStore> = match DpapiFileStore::new(paths.secrets_dir(), ENTROPY)
        {
            Ok(s) => Arc::new(s),
            Err(e) => {
                eprintln!("cannot open the secret store: {e}");
                record(paths.root(), "secret_store_failed", &e);
                return 2;
            }
        };
        if args.set_creds {
            let mut line = String::new();
            let stdin = std::io::stdin();
            let _ = stdin.read_line(&mut line);
            let Ok(api_id) = line.trim().parse::<i32>() else {
                eprintln!("first line must be the numeric api_id");
                return 2;
            };
            line.clear();
            let _ = stdin.read_line(&mut line);
            let creds = ApiCreds {
                api_id,
                api_hash: line.trim().to_owned(),
            };
            return match creds.save(&*secrets) {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("cannot store the credentials: {e}");
                    1
                }
            };
        }
        let Some(_mutex) = single_instance(paths.root()) else {
            eprintln!("another agent is already running");
            return 3;
        };
        start_error::clear(paths.root());
        let _log = match logging::init(&paths.logs_dir()) {
            Ok(g) => g,
            Err(e) => {
                eprintln!("cannot start logging: {e}");
                record(paths.root(), "logging_failed", &e);
                return 2;
            }
        };
        let creds = match ApiCreds::resolve(&*secrets) {
            Ok(Some(c)) => c,
            _ => {
                eprintln!("no Telegram api credentials: run `telefs-agent --set-creds` first");
                record(
                    paths.root(),
                    "missing_credentials",
                    "no Telegram api credentials",
                );
                return 2;
            }
        };
        let pipe = match args.pipe_name.map_or_else(default_pipe_name, Ok) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("cannot build the pipe name: {e}");
                record(paths.root(), "pipe_name_failed", &e);
                return 2;
            }
        };
        let rt = match tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name("agent")
            .build()
        {
            Ok(r) => r,
            Err(e) => {
                eprintln!("cannot start the runtime: {e}");
                record(paths.root(), "runtime_failed", &e);
                return 2;
            }
        };
        let root = paths.root().to_path_buf();
        rt.block_on(async move {
            let session = match MemSession::load(&*secrets) {
                Ok(s) => Arc::new(s),
                Err(e) => {
                    tracing::error!("cannot load the session: {e}");
                    record(&root, "session_failed", &e);
                    return 2;
                }
            };
            let transport = Arc::new(GrammersTransport::start(
                creds.api_id,
                session,
                secrets.clone(),
            ));
            let agent = match Agent::new(AgentDeps {
                transport: transport.clone(),
                creds,
                secrets,
                mounter: WinFspMounter,
                paths,
                timings: Timings::default(),
            }) {
                Ok(a) => a,
                Err(e) => {
                    tracing::error!("cannot start the agent: {e}");
                    record(&root, "agent_failed", &e);
                    return 2;
                }
            };
            agent.set_proxy_control(transport.clone());
            let listener = match PipeListener::bind(&pipe) {
                Ok(l) => l,
                Err(e) => {
                    tracing::error!("cannot create the pipe {pipe}: {e}");
                    record(&root, "pipe_failed", &e);
                    return 3;
                }
            };
            // Windows ends higher levels first (programs default to 0x280): the window gets to
            // ask the user to wait while this process still holds the files in memory.
            #[cfg(windows)]
            // SAFETY: changes only this process's own place in the shutdown order.
            unsafe {
                windows_sys::Win32::System::Threading::SetProcessShutdownParameters(0x100, 0);
            }
            let stop = agent.shutdown_requested();
            let startup_agent = agent.clone();
            let startup_root = root.clone();
            let (serving, startup) = spawn_agent_service(listener, agent.clone(), async move {
                startup_agent.start().await;
                start_error::clear(&startup_root);
            });
            tracing::info!("agent IPC ready on {pipe}");
            tokio::select! {
                () = stop.cancelled() => {}
                _ = tokio::signal::ctrl_c() => {}
            }
            startup.abort();
            let _ = startup.await;
            // The window stays able to connect while unsaved edits hold the shutdown.
            agent.shutdown().await;
            serving.abort();
            let _ = serving.await;
            // A session revoked by a sign-out in this run must stay wiped: writing it back here
            // would bring it to life again when the server could not be told about the sign-out.
            if !agent.may_save_session() {
                tracing::info!("signed out in this run: the session is not saved again");
            } else if let Err(e) = transport.save_session() {
                tracing::warn!("cannot save the session: {e}");
            }
            0
        })
    }

    fn run_shutdown(args: Args) -> i32 {
        let Some(paths) = Paths::resolve(args.data_dir) else {
            eprintln!("cannot determine the data directory (set --data-dir or APPDATA)");
            return 2;
        };
        let pipe = match args.pipe_name.map_or_else(default_pipe_name, Ok) {
            Ok(pipe) => pipe,
            Err(error) => {
                eprintln!("cannot build the pipe name: {error}");
                return 2;
            }
        };
        let runtime = match tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name("agent-shutdown")
            .build()
        {
            Ok(runtime) => runtime,
            Err(error) => {
                eprintln!("cannot start the shutdown runtime: {error}");
                return 2;
            }
        };
        match runtime.block_on(stop_agent(paths.root(), &pipe)) {
            Ok(()) => 0,
            Err(error) => {
                eprintln!("cannot stop the TeleFS agent: {error}");
                1
            }
        }
    }

    fn pipe_not_found(error: &io::Error) -> bool {
        error.kind() == io::ErrorKind::NotFound
            || error.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32)
    }

    async fn stop_agent(root: &std::path::Path, pipe_name: &str) -> Result<(), String> {
        if let Some(_mutex) = single_instance(root) {
            return match connect(pipe_name).await {
                Ok(connection) => {
                    drop(connection);
                    Err("a TeleFS agent with a different data directory is running".into())
                }
                Err(error) if pipe_not_found(&error) => Ok(()),
                Err(error) => Err(format!("cannot check the agent pipe: {error}")),
            };
        }

        let connection = connect(pipe_name)
            .await
            .map_err(|error| format!("cannot connect to the running agent: {error}"))?;
        let mut client = Client::new(connection);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
        loop {
            match tokio::time::timeout_at(deadline, client.call(RequestBody::Shutdown)).await {
                Ok(Ok(ResponseBody::Ack)) => break,
                Ok(Ok(_)) => {
                    return Err("the running agent returned an unexpected shutdown response".into());
                }
                Ok(Err(ClientError::Server(error))) if error.code == ErrorCode::Conflict => {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                Ok(Err(error)) => {
                    return Err(format!("the running agent rejected shutdown: {error}"));
                }
                Err(_) => return Err("the running agent did not stop in time".into()),
            }
        }
        drop(client);

        tokio::time::timeout_at(deadline, async {
            loop {
                if single_instance(root).is_some() {
                    return Ok(());
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .map_err(|_| "the running agent did not stop in time".to_owned())?
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use telefs_ipc::protocol::{AuthInfo, ErrorBody, Event, PROTOCOL_VERSION, StatusInfo};
        use tokio::sync::broadcast;

        struct StartingHandler(broadcast::Sender<Event>);

        impl Handler for StartingHandler {
            async fn handle(&self, body: RequestBody) -> Result<ResponseBody, ErrorBody> {
                match body {
                    RequestBody::Status => Ok(ResponseBody::Status(StatusInfo {
                        protocol: PROTOCOL_VERSION,
                        agent_version: "1.0.2-r".into(),
                        uptime_secs: 0,
                        auth: AuthInfo::Checking,
                        drives: 1,
                        mounted: 0,
                    })),
                    _ => Ok(ResponseBody::Ack),
                }
            }

            fn subscribe(&self) -> broadcast::Receiver<Event> {
                self.0.subscribe()
            }
        }

        #[tokio::test]
        async fn pipe_answers_status_while_startup_is_pending() {
            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let pipe = format!(
                r"\\.\pipe\telefs-agent-startup-test-{}-{nonce}",
                std::process::id()
            );
            let listener = PipeListener::bind(&pipe).unwrap();
            let handler = Arc::new(StartingHandler(broadcast::channel(4).0));
            let (serving, startup) =
                spawn_agent_service(listener, handler, std::future::pending::<()>());

            let connection = tokio::time::timeout(Duration::from_secs(2), connect(&pipe))
                .await
                .expect("the startup pipe was not accepted")
                .unwrap();
            let mut client = Client::new(connection);
            assert_eq!(
                client.call(RequestBody::Subscribe).await.unwrap(),
                ResponseBody::Subscribed
            );
            let ResponseBody::Status(status) = client.call(RequestBody::Status).await.unwrap()
            else {
                panic!("expected startup status")
            };
            assert_eq!(status.auth, AuthInfo::Checking);
            assert!(!startup.is_finished());

            drop(client);
            startup.abort();
            let _ = startup.await;
            serving.abort();
            let _ = serving.await;
        }
    }
}
