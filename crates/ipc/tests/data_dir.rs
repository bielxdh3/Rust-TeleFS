//! Where TeleFS keeps its data: the one rule the agent and the window share.
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use telefs_ipc::data_dir::resolve_from;

fn p(s: &str) -> PathBuf {
    PathBuf::from(s)
}

fn existing<'a>(paths: &'a [&str]) -> impl Fn(&Path) -> bool + 'a {
    let set: HashSet<PathBuf> = paths.iter().map(|s| p(s)).collect();
    move |path| set.contains(path)
}

#[test]
fn the_environment_variable_wins_over_everything() {
    let got = resolve_from(
        Some(p(r"D:\custom")),
        Some(p(r"E:\TeleFS")),
        Some(p(r"C:\Users\x\AppData\Roaming")),
        existing(&[r"E:\TeleFS\portable"]),
    );
    assert_eq!(got, Some(p(r"D:\custom")));
}

#[test]
fn a_portable_marker_next_to_the_exe_keeps_the_data_next_to_it() {
    for marker in [r"E:\TeleFS\portable", r"E:\TeleFS\TeleFS-data"] {
        let got = resolve_from(
            None,
            Some(p(r"E:\TeleFS")),
            Some(p(r"C:\Users\x\AppData\Roaming")),
            existing(&[marker]),
        );
        assert_eq!(got, Some(p(r"E:\TeleFS\TeleFS-data")), "{marker}");
    }
}

#[test]
fn an_installed_layout_without_the_marker_uses_appdata() {
    let got = resolve_from(
        None,
        Some(p(r"C:\Users\x\AppData\Local\Programs\TeleFS")),
        Some(p(r"C:\Users\x\AppData\Roaming")),
        existing(&[]),
    );
    assert_eq!(got, Some(p(r"C:\Users\x\AppData\Roaming\TeleFS")));
}

#[test]
fn without_any_source_there_is_no_data_dir() {
    assert_eq!(resolve_from(None, None, None, existing(&[])), None);
    // a marker needs an exe folder to sit in
    assert_eq!(
        resolve_from(None, None, None, existing(&[r"E:\TeleFS\portable"])),
        None
    );
}
