//! The reason the agent could not start, left in a small file for the window to read.
//!
//! The agent has no console, so a startup failure printed to stderr is never seen. It also writes
//! `<data dir>\logs\agent-start-error.json` (or `<data dir>\agent-start-error.json` when the logs
//! folder itself is the problem). Only short, non-secret text belongs in `detail`.

use serde::{Deserialize, Serialize};
use std::io;
use std::path::{Path, PathBuf};

pub const FILE_NAME: &str = "agent-start-error.json";
const MAX_DETAIL: usize = 300;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartError {
    /// A stable machine-readable reason, for example `logging_failed`.
    pub code: String,
    /// One short line with the underlying error.
    pub detail: String,
}

impl StartError {
    pub fn new(code: impl Into<String>, detail: impl Into<String>) -> Self {
        let detail: String = detail
            .into()
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .take(MAX_DETAIL)
            .collect();
        Self {
            code: code.into(),
            detail,
        }
    }
}

fn files(root: &Path) -> [PathBuf; 2] {
    [root.join("logs").join(FILE_NAME), root.join(FILE_NAME)]
}

/// Writes the reason under `root` (the data directory).
pub fn write(root: &Path, error: &StartError) -> io::Result<()> {
    let json = serde_json::to_vec(error).map_err(io::Error::other)?;
    let mut last = None;
    for file in files(root) {
        let attempt = file
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&file, &json));
        match attempt {
            Ok(()) => return Ok(()),
            Err(e) => last = Some(e),
        }
    }
    Err(last.unwrap_or_else(|| io::Error::other("no place to write")))
}

/// The reason left by the last failed start, if any.
pub fn read(root: &Path) -> Option<StartError> {
    files(root).iter().find_map(|file| {
        let bytes = std::fs::read(file).ok()?;
        serde_json::from_slice::<StartError>(&bytes).ok()
    })
}

/// Removes any reason left by an earlier failed start.
pub fn clear(root: &Path) {
    for file in files(root) {
        let _ = std::fs::remove_file(file);
    }
}
