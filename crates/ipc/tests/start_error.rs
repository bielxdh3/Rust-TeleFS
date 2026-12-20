//! The agent leaves the reason it could not start in a small file the window can read.
use std::path::PathBuf;
use telefs_ipc::start_error::{StartError, clear, read, write};

fn dir(name: &str) -> PathBuf {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("start-error-{name}"));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn a_written_reason_is_read_back_from_the_logs_folder() {
    let root = dir("roundtrip");
    write(&root, &StartError::new("pipe_failed", "pipe busy")).unwrap();
    assert!(root.join("logs").join("agent-start-error.json").is_file());
    let got = read(&root).unwrap();
    assert_eq!(got.code, "pipe_failed");
    assert_eq!(got.detail, "pipe busy");
}

#[test]
fn no_file_means_no_reason() {
    assert_eq!(read(&dir("none")), None);
}

#[test]
fn clearing_removes_the_reason() {
    let root = dir("clear");
    write(&root, &StartError::new("x", "y")).unwrap();
    clear(&root);
    assert_eq!(read(&root), None);
    clear(&root);
}

#[test]
fn a_garbled_file_is_ignored() {
    let root = dir("garbled");
    std::fs::create_dir_all(root.join("logs")).unwrap();
    std::fs::write(root.join("logs").join("agent-start-error.json"), b"{nope").unwrap();
    assert_eq!(read(&root), None);
}

#[test]
fn when_the_logs_folder_is_unusable_the_reason_goes_to_the_data_folder() {
    let root = dir("fallback");
    std::fs::write(root.join("logs"), b"a file, not a folder").unwrap();
    write(&root, &StartError::new("logging_failed", "no logs")).unwrap();
    assert_eq!(read(&root).unwrap().code, "logging_failed");
}

#[test]
fn the_detail_is_one_short_line() {
    let e = StartError::new("c", format!("a\nb\u{7}{}", "x".repeat(1000)));
    assert!(!e.detail.contains('\n') && !e.detail.contains('\u{7}'));
    assert!(e.detail.chars().count() <= 300);
}
