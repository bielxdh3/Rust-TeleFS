use super::*;
use telefs_ipc::start_error::StartError;

struct Down;

impl Connector for Down {
    type Stream = tokio::io::DuplexStream;

    async fn connect(&self) -> io::Result<Self::Stream> {
        Err(io::Error::new(io::ErrorKind::NotFound, "no agent"))
    }

    fn start_error(&self) -> Option<StartError> {
        Some(StartError::new("logging_failed", "no logs"))
    }
}

#[test]
fn a_missing_agent_comes_with_the_reason_it_left() {
    let mut backend = WorkerBackend::spawn(Down, Arc::new(|| {})).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut seen = Vec::new();
    while std::time::Instant::now() < deadline {
        seen.extend(backend.drain());
        if seen
            .iter()
            .any(|m| matches!(m, Incoming::AgentStartError(Some(_))))
        {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("no start error reported: {seen:?}");
}
