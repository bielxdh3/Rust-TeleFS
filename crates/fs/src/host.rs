//! Protocol and policy of `telefs-fs-host`, the separate process that serves a volume for tests.
//!
//! Why a separate process: a process that serves a WinFsp volume must never do I/O on that same
//! volume. If its dispatcher stops, the client thread stays blocked in the kernel on a request
//! the dead server will never answer, and the whole process becomes unkillable. So tests are
//! pure clients; the host only mounts, waits and unmounts, and a watchdog bounds its lifetime.

use std::time::{Duration, Instant};

/// Hard limit on a host's lifetime: it unmounts and exits by then.
pub const WATCHDOG: Duration = Duration::from_secs(30);
/// How long the host waits for `unmount` before it terminates itself.
pub const UNMOUNT_DEADLINE: Duration = Duration::from_secs(10);

/// Mount points must be directories. Drive letters (`X:`, `*:`, `*`) are refused for tests/spikes.
pub fn is_drive_letter_mount(mount_point: &str) -> bool {
    let m = mount_point.trim_end_matches(['\\', '/']);
    m == "*"
        || (m.len() == 2
            && m.ends_with(':')
            && m.chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '*'))
}

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    /// Run the volume's upload queue and answer `UPLOADS <n>`.
    Uploads,
    /// Answer `PUTS <n>`: how many part uploads the remote has seen so far.
    Puts,
    /// Answer `LISTINGS <n>`: how many whole directory listings the mount has built so far.
    Listings,
    /// Refuse every change from now on, as a drive whose login is not confirmed yet does;
    /// answer `BLOCKED`.
    Block,
    /// Drive the fake remote or the callback probe (see the host binary); the words of the line.
    Control(Vec<String>),
    /// Unmount and exit; answer `BYE drained=<bool> left=<n>`.
    Quit,
    Unknown(String),
}

pub fn parse_command(line: &str) -> Command {
    match line.trim() {
        "uploads" => Command::Uploads,
        "puts" => Command::Puts,
        "listings" => Command::Listings,
        "block" => Command::Block,
        "quit" => Command::Quit,
        other => {
            let words: Vec<String> = other.split_whitespace().map(str::to_owned).collect();
            match words.first().map(String::as_str) {
                Some(
                    "rule" | "release" | "held" | "clear" | "log" | "mark" | "gate" | "ungate"
                    | "fail" | "remove",
                ) => Command::Control(words),
                _ => Command::Unknown(other.to_owned()),
            }
        }
    }
}

pub fn format_bye(drained: bool, left: usize) -> String {
    format!("BYE drained={drained} left={left}")
}

pub fn parse_bye(line: &str) -> Option<(bool, usize)> {
    let rest = line.strip_prefix("BYE drained=")?;
    let (d, l) = rest.split_once(" left=")?;
    Some((d.parse().ok()?, l.trim().parse().ok()?))
}

/// What one `uploads` command answers.
#[derive(Debug, PartialEq, Eq)]
pub enum UploadsReply {
    /// The queue ran to the end; the count is the number of uploads it finished.
    Done(usize),
    /// The queue reported an error; it is shown, never counted as zero successes.
    Failed(String),
    /// The watchdog budget ran out first: the host unmounts instead of answering.
    OutOfBudget,
}

/// Runs one `uploads` command inside the watchdog budget that is left.
pub async fn bounded_uploads<T, E: std::fmt::Display>(
    budget: Duration,
    run: impl std::future::Future<Output = Result<Vec<T>, E>>,
) -> UploadsReply {
    match tokio::time::timeout(budget, run).await {
        Ok(Ok(done)) => UploadsReply::Done(done.len()),
        Ok(Err(error)) => UploadsReply::Failed(error.to_string()),
        Err(_elapsed) => UploadsReply::OutOfBudget,
    }
}

/// Fixed deadline measured from creation.
pub struct Watchdog {
    deadline: Instant,
}

impl Watchdog {
    pub fn new(limit: Duration) -> Self {
        Self {
            deadline: Instant::now() + limit,
        }
    }

    pub fn remaining(&self) -> Duration {
        self.deadline.saturating_duration_since(Instant::now())
    }

    pub fn expired(&self) -> bool {
        self.remaining().is_zero()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drive_letters_are_refused_directories_are_not() {
        for m in ["X:", "x:", "*:", "*", "Z:\\", "w:/"] {
            assert!(is_drive_letter_mount(m), "{m}");
        }
        for m in [
            r"C:\work\target\tmp\mnt",
            "target/tmp/mnt",
            r"D:\a\Rust-TeleFS\mnt",
            "mnt",
        ] {
            assert!(!is_drive_letter_mount(m), "{m}");
        }
    }

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
    }

    #[test]
    fn an_uploads_command_stops_at_the_watchdog_budget() {
        // A queue that never finishes must not keep the host past its own limit. The outer guard
        // only exists so that a regression fails the test instead of hanging it.
        let rt = runtime();
        let reply = rt.block_on(async {
            let stalled = std::future::pending::<Result<Vec<u8>, String>>();
            tokio::time::timeout(
                Duration::from_secs(5),
                bounded_uploads(Duration::from_millis(50), stalled),
            )
            .await
        });
        assert_eq!(
            reply.expect("the uploads command ignored the watchdog budget"),
            UploadsReply::OutOfBudget
        );
    }

    #[test]
    fn an_uploads_command_reports_its_count_or_its_error() {
        let rt = runtime();
        let done = rt.block_on(bounded_uploads(Duration::from_secs(5), async {
            Ok::<Vec<u8>, String>(vec![1, 2])
        }));
        assert_eq!(done, UploadsReply::Done(2));
        let failed = rt.block_on(bounded_uploads(Duration::from_secs(5), async {
            Err::<Vec<u8>, String>("disk full".into())
        }));
        assert_eq!(failed, UploadsReply::Failed("disk full".into()));
    }

    #[test]
    fn commands_and_bye_round_trip() {
        assert_eq!(parse_command("uploads\r\n"), Command::Uploads);
        assert_eq!(parse_command(" quit "), Command::Quit);
        assert_eq!(parse_command("puts"), Command::Puts);
        assert_eq!(parse_command("rm -rf"), Command::Unknown("rm -rf".into()));
        assert_eq!(parse_bye(&format_bye(true, 0)), Some((true, 0)));
        assert_eq!(parse_bye(&format_bye(false, 3)), Some((false, 3)));
        assert_eq!(parse_bye("READY"), None);
    }

    #[test]
    fn watchdog_expires() {
        let w = Watchdog::new(Duration::from_millis(30));
        assert!(!w.expired());
        std::thread::sleep(Duration::from_millis(60));
        assert!(w.expired());
        assert_eq!(w.remaining(), Duration::ZERO);
        assert!(WATCHDOG <= Duration::from_secs(30));
    }
}
