//! Logging to a rotating file with secrets removed before anything is written.

use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use tracing_subscriber::fmt::MakeWriter;

fn is_b64url(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'_'
}

/// Removes login tokens (`tg://login?token=...`), phone numbers (`+` and 7 to 15 digits) and
/// 32-character hexadecimal strings (api_hash, hashes of secrets).
pub fn redact(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let b = line.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let rest = &line[i..];
        if let Some(r) = rest.strip_prefix("tg://login?token=") {
            out.push_str("tg://login?token=<redacted>");
            i += "tg://login?token=".len() + r.bytes().take_while(|&c| is_b64url(c)).count();
        } else if b[i] == b'+' && b[i + 1..].iter().take_while(|c| c.is_ascii_digit()).count() >= 7
        {
            out.push_str("+<redacted>");
            i += 1 + b[i + 1..].iter().take_while(|c| c.is_ascii_digit()).count();
        } else if b[i].is_ascii_hexdigit() && (i == 0 || !is_b64url(b[i - 1])) {
            let n = b[i..].iter().take_while(|c| c.is_ascii_hexdigit()).count();
            let end = i + n;
            if n == 32 && (end == b.len() || !is_b64url(b[end])) {
                out.push_str("<redacted-hex>");
            } else {
                out.push_str(&line[i..end]);
            }
            i = end;
        } else {
            let ch = rest.chars().next().unwrap_or(' ');
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

/// Collects one event's bytes and writes them redacted when dropped.
pub struct RedactingWriter<W: Write> {
    inner: W,
    buf: Vec<u8>,
}

impl<W: Write> Write for RedactingWriter<W> {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.buf.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        if !self.buf.is_empty() {
            let clean = redact(&String::from_utf8_lossy(&self.buf));
            self.buf.clear();
            self.inner.write_all(clean.as_bytes())?;
        }
        self.inner.flush()
    }
}

impl<W: Write> Drop for RedactingWriter<W> {
    fn drop(&mut self) {
        let _ = self.flush();
    }
}

pub struct RedactingMakeWriter<M>(pub M);

impl<'a, M: MakeWriter<'a>> MakeWriter<'a> for RedactingMakeWriter<M> {
    type Writer = RedactingWriter<M::Writer>;

    fn make_writer(&'a self) -> Self::Writer {
        RedactingWriter {
            inner: self.0.make_writer(),
            buf: Vec::new(),
        }
    }
}

/// Daily rotating file `agent.log.<date>` in `dir`, seven files kept. Keep the guard alive.
pub fn init(dir: &Path) -> std::io::Result<tracing_appender::non_blocking::WorkerGuard> {
    std::fs::create_dir_all(dir)?;
    let file = tracing_appender::rolling::RollingFileAppender::builder()
        .rotation(tracing_appender::rolling::Rotation::DAILY)
        .filename_prefix("agent.log")
        .max_log_files(7)
        .build(dir)
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    let (writer, guard) = tracing_appender::non_blocking(file);
    let _ = tracing_subscriber::fmt()
        .with_writer(RedactingMakeWriter(writer))
        .with_ansi(false)
        .with_max_level(tracing::Level::INFO)
        .try_init();
    Ok(guard)
}

/// The agent's answer to `Diagnostics`.
pub fn diagnostics(dir: &Path, request: &telefs_ipc::protocol::RequestBody) -> Vec<String> {
    match request {
        telefs_ipc::protocol::RequestBody::Diagnostics { max_lines } => {
            tail(dir, *max_lines as usize)
        }
        _ => Vec::new(),
    }
}

/// The log files in `dir`.
fn log_files(dir: &Path) -> std::io::Result<Vec<std::fs::DirEntry>> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_name().to_string_lossy().starts_with("agent.log") {
            files.push(entry);
        }
    }
    Ok(files)
}

/// Empties every log file, today's and the rotated ones. They are truncated, not deleted: the
/// logger holds today's open, and would go on writing into a deleted file until midnight.
pub fn clear(dir: &Path) -> std::io::Result<()> {
    let files = match log_files(dir) {
        // nothing was ever logged
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        files => files?,
    };
    for file in files {
        std::fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(file.path())?;
    }
    Ok(())
}

/// The last `max` lines of the log files (already redacted when written): newest file first,
/// then older ones until `max`.
pub fn tail(dir: &Path, max: usize) -> Vec<String> {
    let mut files = log_files(dir).unwrap_or_default();
    files.sort_by_key(|e| std::cmp::Reverse(e.file_name()));
    let mut newest_first = Vec::new();
    for file in files {
        if newest_first.len() >= max {
            break;
        }
        // a file that cannot be read is left out
        let _ = tail_file(&file.path(), max, &mut newest_first);
    }
    newest_first.reverse();
    newest_first
}

/// Smallest piece of a log file read at a time.
const TAIL_BLOCK: u64 = 64 << 10;

/// Adds the lines of `path` to `newest_first`, reading from its end only as far back as `max`
/// asks.
fn tail_file(path: &Path, max: usize, newest_first: &mut Vec<String>) -> std::io::Result<()> {
    let mut file = std::fs::File::open(path)?;
    let mut start = file.metadata()?.len();
    let mut pending = Vec::new();
    while start > 0 && newest_first.len() < max {
        // at least as much as is held over, so it is not copied again and again
        let size = TAIL_BLOCK.max(pending.len() as u64).min(start);
        start -= size;
        let mut block = vec![0; size as usize];
        file.seek(SeekFrom::Start(start))?;
        file.read_exact(&mut block)?;
        block.append(&mut pending);
        // the first line of a block is whole only at the start of the file
        let cut = if start == 0 {
            0
        } else {
            let first_end = block.iter().position(|&b| b == b'\n');
            first_end.map_or(block.len(), |end| end + 1)
        };
        let text = std::str::from_utf8(&block[cut..])
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        newest_first.extend(
            text.lines()
                .rev()
                .take(max - newest_first.len())
                .map(redact),
        );
        block.truncate(cut);
        pending = block;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_phones_and_hashes_are_removed() {
        let r = redact("qr tg://login?token=AbC-d_9xyz ok");
        assert_eq!(r, "qr tg://login?token=<redacted> ok");
        assert_eq!(redact("call +5511999990000 now"), "call +<redacted> now");
        assert_eq!(
            redact("hash 0123456789abcdef0123456789abcdef end"),
            "hash <redacted-hex> end"
        );
    }

    #[test]
    fn ordinary_text_survives() {
        for s in [
            "drive d1 mounted at Y:",
            "uploaded 1048576 bytes in 3 parts",
            "x+1 = 2",
            "id 0123abcd",
            "áéí ünï",
        ] {
            assert_eq!(redact(s), s);
        }
        // a 40-hex string (git sha, blake3 prefix) is not a 32-char secret
        let sha = "a".repeat(40);
        assert_eq!(redact(&sha), sha);
    }

    #[test]
    fn the_writer_redacts_before_the_file() {
        let mut sink = Vec::new();
        {
            let mut w = RedactingWriter {
                inner: &mut sink,
                buf: Vec::new(),
            };
            w.write_all(b"login tg://login?token=SECRETSECRET for +551199999")
                .unwrap();
        }
        let s = String::from_utf8(sink).unwrap();
        assert!(
            !s.contains("SECRETSECRET") && !s.contains("551199999"),
            "{s}"
        );
    }

    fn stamped(i: u32) -> String {
        format!("2026-12-31T10:00:00.{i:06}Z INFO line {i}")
    }

    /// Each poll read whole log files: a day of them is megabytes, seven days after a clear.
    #[test]
    fn only_the_end_of_the_log_is_read() {
        let d = tempfile::tempdir().unwrap();
        // not text: reading this far back would give nothing at all
        let mut text = vec![0xff, b'\r', b'\n'];
        for i in 0..20_000 {
            text.extend(format!("{}\r\n", stamped(i)).into_bytes());
        }
        std::fs::write(d.path().join("agent.log.2026-12-31"), text).unwrap();
        assert_eq!(tail(d.path(), 2), vec![stamped(19_998), stamped(19_999)]);
    }

    /// Reading backwards in blocks must give what reading the whole file gave.
    #[test]
    fn a_tail_across_blocks_is_the_end_of_the_whole_file() {
        let d = tempfile::tempdir().unwrap();
        let mut text = String::from("before any time\n");
        for i in 0..6_000 {
            text.push_str(&format!("{}\n  continued {i} ü\n", stamped(i)));
        }
        std::fs::write(d.path().join("agent.log.2026-12-31"), &text).unwrap();
        let whole: Vec<&str> = text.lines().collect();
        assert_eq!(tail(d.path(), 5_000), whole[whole.len() - 5_000..]);
        assert_eq!(tail(d.path(), 100_000), whole);
    }

    /// The logger keeps today's file open across a clear, and what it writes next must show.
    #[test]
    fn clearing_empties_every_file_and_the_logger_goes_on() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("agent.log.2000-01-01"), "rotated\n").unwrap();
        std::fs::write(d.path().join("other.txt"), "not a log\n").unwrap();
        let mut log = tracing_appender::rolling::daily(d.path(), "agent.log");
        log.write_all(b"before\n").unwrap();
        log.flush().unwrap();

        clear(&d.path().join("nope")).unwrap();
        clear(d.path()).unwrap();
        assert!(tail(d.path(), 10).is_empty(), "{:?}", tail(d.path(), 10));

        log.write_all(b"after\n").unwrap();
        log.flush().unwrap();
        assert_eq!(tail(d.path(), 10), vec!["after"]);
        let other = std::fs::read_to_string(d.path().join("other.txt")).unwrap();
        assert_eq!(other, "not a log\n");
    }

    #[test]
    fn tail_reads_the_newest_file() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("agent.log.2026-12-10"), "old\n").unwrap();
        std::fs::write(d.path().join("agent.log.2026-12-11"), "a\nb\nc\n").unwrap();
        assert_eq!(tail(d.path(), 2), vec!["b", "c"]);
        assert!(tail(&d.path().join("nope"), 5).is_empty());
    }
}
