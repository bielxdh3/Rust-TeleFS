use super::*;
use crate::i18n::{Lang, tr_in};

#[test]
fn every_known_reason_has_a_portuguese_text() {
    for code in KNOWN_CODES {
        let en = friendly(code).unwrap_or_else(|| panic!("no text for {code}"));
        assert_ne!(tr_in(Lang::PtBr, en), en, "{code} is not translated");
    }
}

#[test]
fn an_unknown_reason_has_no_friendly_text() {
    assert_eq!(friendly("something_new"), None);
}

#[test]
fn the_window_reads_the_reason_from_the_data_folder() {
    let root = std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .join("ui-start-error");
    let _ = std::fs::remove_dir_all(&root);
    telefs_ipc::start_error::write(
        &root,
        &telefs_ipc::start_error::StartError::new("logging_failed", "d"),
    )
    .unwrap();
    assert_eq!(
        load_from(Some(root.clone()), None).unwrap().code,
        "logging_failed"
    );
    assert_eq!(load_from(None, Some(root.join("missing"))), None);
}
