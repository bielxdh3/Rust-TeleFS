//! `telefs-agent.exe`: the per-user background process.
//!
//! Usage: `telefs-agent [--data-dir DIR] [--pipe-name NAME]`, `--shutdown`, `--set-creds` (reads api_id and
//! api_hash from two stdin lines and stores them with DPAPI), or
//! `--backup-legacy-from DIR --backup-legacy-to DIR [--confirm-copy]` (sanitized copy only).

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
    use std::io::{self, Write};
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Duration;
    use telefs_agent::config::Paths;
    use telefs_agent::mounter::WinFspMounter;
    use telefs_agent::{Agent, AgentDeps, Timings, logging};
    use telefs_ipc::conn::{Client, serve_connection};
    use telefs_ipc::pipe::{PipeListener, connect, default_pipe_name};
    use telefs_ipc::protocol::{RequestBody, ResponseBody};
    use telefs_telegram::grammers_impl::{GrammersTransport, MemSession};
    use telefs_telegram::secrets::{ApiCreds, DpapiFileStore, SecretStore};
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, GetLastError,
    };
    use windows_sys::Win32::System::Threading::CreateMutexW;

    const ENTROPY: &[u8] = b"telefs-agent-v1";

    struct Args {
        data_dir: Option<PathBuf>,
        pipe_name: Option<String>,
        shutdown: bool,
        set_creds: bool,
        legacy_backup: Option<(PathBuf, PathBuf, bool)>,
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
            legacy_backup: None,
        };
        let mut backup_from = None;
        let mut backup_to = None;
        let mut confirm_copy = false;
        let mut it = args;
        while let Some(k) = it.next() {
            match k.as_str() {
                "--data-dir" => {
                    a.data_dir = Some(it.next().ok_or("--data-dir needs a value")?.into())
                }
                "--pipe-name" => a.pipe_name = Some(it.next().ok_or("--pipe-name needs a value")?),
                "--shutdown" => a.shutdown = true,
                "--set-creds" => a.set_creds = true,
                "--backup-legacy-from" => {
                    backup_from = Some(PathBuf::from(
                        it.next().ok_or("--backup-legacy-from needs a value")?,
                    ))
                }
                "--backup-legacy-to" => {
                    backup_to = Some(PathBuf::from(
                        it.next().ok_or("--backup-legacy-to needs a value")?,
                    ))
                }
                "--confirm-copy" => confirm_copy = true,
                other => return Err(format!("unknown argument {other}")),
            }
        }
        if a.shutdown
            && (a.set_creds || backup_from.is_some() || backup_to.is_some() || confirm_copy)
        {
            return Err("--shutdown cannot be combined with other commands".into());
        }
        if backup_from.is_some() || backup_to.is_some() || confirm_copy {
            if a.data_dir.is_some() || a.pipe_name.is_some() || a.set_creds {
                return Err("legacy backup cannot be combined with other commands".into());
            }
            let (Some(from), Some(to)) = (backup_from, backup_to) else {
                return Err(
                    "legacy backup needs both --backup-legacy-from and --backup-legacy-to".into(),
                );
            };
            a.legacy_backup = Some((from, to, confirm_copy));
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
        if let Some((source, destination, confirm_copy)) = args.legacy_backup {
            let plan = match telefs_agent::distribution::preview_legacy_backup(&source) {
                Ok(plan) => plan,
                Err(e) => {
                    eprintln!("cannot preview legacy data: {e}");
                    return 1;
                }
            };
            println!("Sanitized legacy settings selected for a copy-only backup:");
            for file in &plan.files {
                println!("{}  {}", file.blake3, file.relative_path.display());
            }
            println!("The source will not be changed and this backup will not be imported.");
            if !confirm_copy {
                println!("Preview only. Add --confirm-copy to write the backup.");
                return 0;
            }
            print!("Type COPY to confirm this exact preview: ");
            let _ = std::io::stdout().flush();
            let mut confirmation = String::new();
            if std::io::stdin().read_line(&mut confirmation).is_err()
                || confirmation.trim() != "COPY"
            {
                eprintln!("legacy backup cancelled; no files were copied");
                return 2;
            }
            return match telefs_agent::distribution::copy_legacy_backup(&plan, &destination, true) {
                Ok(report) => {
                    println!("Copied {} sanitized settings files.", report.files.len());
                    0
                }
                Err(e) => {
                    eprintln!("cannot create legacy backup: {e}");
                    1
                }
            };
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
        let _log = match logging::init(&paths.logs_dir()) {
            Ok(g) => g,
            Err(e) => {
                eprintln!("cannot start logging: {e}");
                return 2;
            }
        };
        let creds = match ApiCreds::load(&*secrets) {
            Ok(Some(c)) => c,
            _ => {
                eprintln!("no Telegram api credentials: run `telefs-agent --set-creds` first");
                return 2;
            }
        };
        let pipe = match args.pipe_name.map_or_else(default_pipe_name, Ok) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("cannot build the pipe name: {e}");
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
                return 2;
            }
        };
        rt.block_on(async move {
            let session = match MemSession::load(&*secrets) {
                Ok(s) => Arc::new(s),
                Err(e) => {
                    tracing::error!("cannot load the session: {e}");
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
                    return 2;
                }
            };
            let mut listener = match PipeListener::bind(&pipe) {
                Ok(l) => l,
                Err(e) => {
                    tracing::error!("cannot create the pipe {pipe}: {e}");
                    return 3;
                }
            };
            agent.start().await;
            tracing::info!("agent ready on {pipe}");
            let stop = agent.shutdown_requested();
            let serving = {
                let agent = agent.clone();
                tokio::spawn(async move {
                    loop {
                        match listener.accept().await {
                            Ok(conn) => {
                                tokio::spawn(serve_connection(conn, agent.clone()));
                            }
                            Err(e) => {
                                tracing::warn!("accept failed: {e}");
                                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                            }
                        }
                    }
                })
            };
            tokio::select! {
                () = stop.cancelled() => {}
                _ = tokio::signal::ctrl_c() => {}
            }
            serving.abort();
            agent.shutdown().await;
            if let Err(e) = transport.save_session() {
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
        match tokio::time::timeout(Duration::from_secs(5), client.call(RequestBody::Shutdown)).await
        {
            Ok(Ok(ResponseBody::Ack)) => {}
            Ok(Ok(_)) => {
                return Err("the running agent returned an unexpected shutdown response".into());
            }
            Ok(Err(error)) => return Err(format!("the running agent rejected shutdown: {error}")),
            Err(_) => return Err("the running agent did not acknowledge shutdown in time".into()),
        }
        drop(client);

        tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                if single_instance(root).is_some() {
                    return Ok(());
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .map_err(|_| "the running agent did not exit in time".to_owned())?
    }
}
