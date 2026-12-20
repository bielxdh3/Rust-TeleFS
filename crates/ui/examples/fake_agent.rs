//! Development helper: serves the in-memory [`FakeAgent`] on the per-user agent pipe so the real
//! desktop window (`telefs`) can be driven without Telegram, WinFsp or the real agent.
//!
//! `cargo run -p telefs-ui --example fake_agent -- [fresh|demo|2fa]`
//!
//! It never mounts anything and never touches the network. Stop it with Ctrl+C.

#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use std::sync::Arc;
    use telefs_ipc::conn::serve_connection;
    use telefs_ipc::pipe::{PipeListener, default_pipe_name};
    use telefs_ui::fake::FakeAgent;

    let mode = std::env::args().nth(1).unwrap_or_else(|| "demo".into());
    let agent = match mode.as_str() {
        "fresh" => FakeAgent::fresh(),
        "2fa" => FakeAgent::fresh().with_2fa(),
        "demo" => FakeAgent::demo(),
        other => return Err(format!("unknown mode {other}; use fresh, demo or 2fa").into()),
    };
    let agent = Arc::new(agent);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async move {
        let mut listener = PipeListener::bind(&default_pipe_name()?)?;
        eprintln!("fake agent ({mode}) listening; Ctrl+C to stop");
        loop {
            let stream = listener.accept().await?;
            tokio::spawn(serve_connection(stream, agent.clone()));
        }
    })
}

#[cfg(not(windows))]
fn main() {
    eprintln!("The fake agent pipe is available on Windows only.");
}
