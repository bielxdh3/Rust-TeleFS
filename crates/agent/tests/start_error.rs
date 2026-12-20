//! A failed agent start leaves its reason where the window can read it.
#![cfg(windows)]

use std::process::Command;
use telefs_ipc::start_error::read;

#[test]
fn an_agent_that_cannot_start_logging_records_why() {
    let root = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("agent-start-error");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("logs"), b"a file where the logs folder should be").unwrap();
    let status = Command::new(env!("CARGO_BIN_EXE_telefs-agent"))
        .arg("--data-dir")
        .arg(&root)
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(2));
    let reason = read(&root).expect("the agent must leave a start-error file");
    assert_eq!(reason.code, "logging_failed");
    assert!(!reason.detail.is_empty());
}
