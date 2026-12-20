use super::*;
use std::path::PathBuf;

#[test]
fn the_crash_log_sits_next_to_the_agent_logs() {
    assert_eq!(
        log_path_in(Some(PathBuf::from(r"D:\data")), None),
        Some(PathBuf::from(r"D:\data\logs\ui-error.log"))
    );
    assert_eq!(
        log_path_in(None, Some(PathBuf::from(r"C:\Users\x\AppData\Roaming"))),
        Some(PathBuf::from(
            r"C:\Users\x\AppData\Roaming\TeleFS\logs\ui-error.log"
        ))
    );
    assert_eq!(log_path_in(None, None), None);
}

#[test]
fn the_message_explains_the_failure_in_the_users_language() {
    let log = PathBuf::from(r"C:\log\ui-error.log");
    let pt = message(true, "no adapter", Some(&log));
    assert!(pt.contains("O TeleFS não conseguiu abrir"));
    assert!(pt.contains("no adapter"));
    assert!(pt.contains(r"C:\log\ui-error.log"));
    let en = message(false, "no adapter", None);
    assert!(en.contains("TeleFS could not open"));
    assert!(en.contains("no adapter"));
}

#[test]
fn a_report_is_appended_with_a_timestamp() {
    let dir = std::env::temp_dir().join(format!("telefs-crash-{}", std::process::id()));
    let log = dir.join("logs").join("ui-error.log");
    write_report(&log, 1_800_000_000, "first").unwrap();
    write_report(&log, 1_800_000_060, "second").unwrap();
    let text = std::fs::read_to_string(&log).unwrap();
    assert!(text.contains("1800000000 first"));
    assert!(text.contains("1800000060 second"));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_graphics_failure_switches_to_opengl_once() {
    let wgpu = "panicked at wgpu-30.0.2/src/backend/wgpu_core.rs: wgpu error: Validation Error";
    assert!(should_fall_back_to_opengl(wgpu, false));
    assert!(should_fall_back_to_opengl(
        "Wgpu(NoSuitableAdapterFound)",
        false
    ));
    assert!(
        !should_fall_back_to_opengl(wgpu, true),
        "already on OpenGL: report instead of looping"
    );
    assert!(!should_fall_back_to_opengl(
        "the pipe name is invalid",
        false
    ));
}

#[test]
fn the_opengl_choice_is_remembered_in_the_data_dir() {
    let dir = std::env::temp_dir().join(format!("telefs-gl-{}", std::process::id()));
    assert_eq!(
        opengl_marker_in(Some(dir.clone()), None),
        Some(dir.join("use-opengl"))
    );
    let marker = dir.join("use-opengl");
    assert!(!marker.exists());
    remember_opengl(&marker).unwrap();
    assert!(marker.exists());
    std::fs::remove_dir_all(&dir).ok();
}
