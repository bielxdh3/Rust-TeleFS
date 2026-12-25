//! The exports of the `smoke` feature, run on the host.
#![cfg(feature = "smoke")]

use telefs_android_bridge::ffi::{BridgeError, Cancellation, LoginState};
use telefs_android_bridge::smoke::{probe_error, smoke_drive, smoke_login};
use telefs_core::catalog::ROOT_ID;

#[test]
fn probe_error_reports_not_found() {
    let Err(BridgeError::Failed { code, .. }) = probe_error() else {
        panic!("expected an error");
    };
    assert_eq!(code, "not_found");
}

#[tokio::test]
async fn the_smoke_drive_writes_and_reads_back() {
    let dir = tempfile::tempdir().unwrap();
    let drive = smoke_drive(dir.path().to_str().unwrap().to_owned()).unwrap();
    let cancel = Cancellation::new();
    let file = drive.create_file(ROOT_ID, "a".into()).unwrap();
    file.write_at(0, b"hello".to_vec(), cancel.clone())
        .await
        .unwrap();
    assert_eq!(file.read_at(0, 5, cancel).await.unwrap(), b"hello");
}

#[tokio::test]
async fn the_smoke_login_asks_for_the_password_and_signs_in() {
    let login = smoke_login();
    let cancel = Cancellation::new();
    login
        .request_code("+10000000000".into(), cancel.clone())
        .await
        .unwrap();
    let state = login
        .submit_code("24680".into(), cancel.clone())
        .await
        .unwrap();
    let hint = Some("smoke".to_owned());
    assert_eq!(state, LoginState::PasswordRequired { hint });
    login
        .submit_password("made-up".into(), cancel)
        .await
        .unwrap();
    assert_eq!(login.state(), LoginState::LoggedIn);
}
