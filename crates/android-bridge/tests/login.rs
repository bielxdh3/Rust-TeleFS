//! The sign-in steps over a fake Telegram: nothing here reaches the network.

use std::sync::Arc;
use std::time::Duration;
use telefs_android_bridge::error::BridgeError;
use telefs_android_bridge::ffi;
use telefs_android_bridge::login::Login;
use telefs_android_bridge::runtime::Cancellation;
use telefs_telegram::auth::{AuthState, Clock, qr_url};
use telefs_telegram::error::TgError;
use telefs_telegram::secrets::{
    ApiCreds, KEY_SESSION, MemorySecretStore, SecretError, SecretStore,
};
use telefs_telegram::testing::FakeTransport;
use telefs_telegram::transport::{CodeInfo, CodeVia, LoginToken, SignIn};

const PHONE: &str = "+10000000000";
const CODE: &str = "24680";
const PASSWORD: &str = "made-up-password";
const HASH: &str = "0123456789abcdef0123456789abcdef";

fn login_with(secrets: Arc<dyn SecretStore>) -> (Arc<FakeTransport>, Login<FakeTransport>) {
    let transport = Arc::new(FakeTransport::new());
    let creds = ApiCreds {
        api_id: 12345,
        api_hash: HASH.into(),
    };
    let fake = transport.clone();
    let clock: Clock = Arc::new(move || fake.now());
    let login = Login::new(transport.clone(), creds, secrets, clock);
    (transport, login)
}

fn login() -> (
    Arc<FakeTransport>,
    Arc<MemorySecretStore>,
    Arc<Login<FakeTransport>>,
) {
    let secrets = Arc::new(MemorySecretStore::new());
    let (transport, login) = login_with(secrets.clone());
    (transport, secrets, Arc::new(login))
}

fn code<T>(result: Result<T, BridgeError>) -> &'static str {
    match result {
        Ok(_) => panic!("expected an error"),
        Err(error) => error.code.as_str(),
    }
}

fn start_qr(
    login: &Arc<Login<FakeTransport>>,
    cancel: &Cancellation,
) -> tokio::task::JoinHandle<Result<(), BridgeError>> {
    let (login, cancel) = (login.clone(), cancel.clone());
    tokio::spawn(async move { login.run_qr(&cancel).await })
}

async fn qr_shown(login: &Login<FakeTransport>) -> String {
    let mut states = login.subscribe();
    let state = tokio::time::timeout(
        Duration::from_secs(10),
        states.wait_for(|state| matches!(state, AuthState::QrPending { .. })),
    )
    .await
    .expect("a QR code is shown")
    .unwrap()
    .clone();
    match state {
        AuthState::QrPending { url, .. } => url,
        _ => unreachable!(),
    }
}

#[tokio::test]
async fn a_requested_code_says_how_it_was_delivered() {
    let (transport, _, login) = login();
    let cancel = Cancellation::new();
    for (via, delivery) in [
        (CodeVia::App, ffi::CodeDelivery::Phone),
        (CodeVia::Sms, ffi::CodeDelivery::Sms),
        (CodeVia::Call, ffi::CodeDelivery::Call),
        (CodeVia::Other, ffi::CodeDelivery::Phone),
        (CodeVia::Email, ffi::CodeDelivery::Email),
        (CodeVia::EmailSetupSent, ffi::CodeDelivery::EmailSetupSent),
        (CodeVia::EmailSetup, ffi::CodeDelivery::EmailSetup),
    ] {
        transport.set_code_info(CodeInfo {
            via,
            next: None,
            wait_secs: 0,
        });
        let answer = login.request_code(PHONE.into(), &cancel).await.unwrap();
        assert_eq!(answer, delivery, "{via:?}");
    }
}

#[tokio::test]
async fn the_account_gives_the_name_and_phone_for_the_settings() {
    let (_, _, login) = login();
    let account = login.account(&Cancellation::new()).await.unwrap();
    assert_eq!(account.name, "Test Account");
    assert_eq!(account.phone, "10000000000");
}

#[tokio::test]
async fn a_code_can_be_sent_again_and_says_where_it_went() {
    let (transport, _, login) = login();
    let cancel = Cancellation::new();
    login.request_code(PHONE.into(), &cancel).await.unwrap();
    transport.set_code_info(CodeInfo {
        via: CodeVia::Email,
        next: None,
        wait_secs: 0,
    });
    let answer = login.resend_code(&cancel).await.unwrap();
    assert_eq!(answer, ffi::CodeDelivery::Email);
    assert_eq!(transport.calls("resend_code"), 1);
}

#[tokio::test]
async fn phone_and_code_sign_in_and_keep_the_session() {
    let (_, secrets, login) = login();
    let cancel = Cancellation::new();
    login.request_code(PHONE.into(), &cancel).await.unwrap();
    assert_eq!(login.state(), AuthState::CodeSent);
    let state = login.submit_code(CODE.into(), &cancel).await.unwrap();
    assert_eq!(state, AuthState::LoggedIn);
    assert!(secrets.get(KEY_SESSION).unwrap().is_some());
}

#[tokio::test]
async fn an_account_with_2fa_asks_for_the_password_and_a_wrong_one_can_be_retried() {
    let (transport, secrets, login) = login();
    let hint = Some("pet".to_owned());
    transport.push_sign_in(Ok(SignIn::PasswordRequired { hint: hint.clone() }));
    transport.push_password(Err(TgError::rpc(400, "PASSWORD_HASH_INVALID", None)));
    let cancel = Cancellation::new();
    login.request_code(PHONE.into(), &cancel).await.unwrap();
    let asked = AuthState::PasswordRequired { hint };
    assert_eq!(
        login.submit_code(CODE.into(), &cancel).await.unwrap(),
        asked
    );
    let wrong = login.submit_password(PASSWORD.into(), &cancel).await;
    assert_eq!(code(wrong), "password_invalid");
    assert_eq!(login.state(), asked);
    assert!(secrets.get(KEY_SESSION).unwrap().is_none());
    login
        .submit_password(PASSWORD.into(), &cancel)
        .await
        .unwrap();
    assert_eq!(login.state(), AuthState::LoggedIn);
}

#[tokio::test]
async fn a_step_out_of_order_and_a_flood_wait_are_reported() {
    let (transport, _, login) = login();
    let cancel = Cancellation::new();
    let early = login.submit_code(CODE.into(), &cancel).await;
    assert_eq!(code(early), "wrong_state");
    let early = login.submit_password(PASSWORD.into(), &cancel).await;
    assert_eq!(code(early), "wrong_state");
    transport.push_code(Err(TgError::rpc(420, "FLOOD_WAIT", Some(31))));
    let error = login.request_code(PHONE.into(), &cancel).await.unwrap_err();
    assert_eq!(
        (error.code.as_str(), error.retry_after_seconds),
        ("flood_wait", Some(31))
    );
    assert_eq!(login.state(), AuthState::LoggedOut);
}

#[tokio::test]
async fn a_scanned_qr_code_signs_in() {
    let (transport, secrets, login) = login();
    let task = start_qr(&login, &Cancellation::new());
    assert_eq!(qr_shown(&login).await, qr_url(b"token-1"));
    transport.push_export(Ok(LoginToken::Success { dc: Some(2) }));
    transport.trigger_login_update();
    task.await.unwrap().unwrap();
    assert_eq!(login.state(), AuthState::LoggedIn);
    assert!(secrets.get(KEY_SESSION).unwrap().is_some());
}

#[tokio::test]
async fn a_scanned_qr_code_of_a_2fa_account_asks_for_the_password() {
    let (transport, _, login) = login();
    transport.push_export(Err(TgError::rpc(401, "SESSION_PASSWORD_NEEDED", None)));
    let cancel = Cancellation::new();
    login.run_qr(&cancel).await.unwrap();
    assert_eq!(login.state(), AuthState::PasswordRequired { hint: None });
    login
        .submit_password(PASSWORD.into(), &cancel)
        .await
        .unwrap();
    assert_eq!(login.state(), AuthState::LoggedIn);
}

#[tokio::test]
async fn cancelling_the_qr_code_signs_nobody_in() {
    let (_, _, login) = login();
    let cancel = Cancellation::new();
    let task = start_qr(&login, &cancel);
    qr_shown(&login).await;
    cancel.cancel();
    assert_eq!(code(task.await.unwrap()), "cancelled");
    assert_eq!(login.state(), AuthState::LoggedOut);
}

#[tokio::test]
async fn asking_for_a_code_stops_the_qr_code() {
    let (_, _, login) = login();
    let task = start_qr(&login, &Cancellation::new());
    qr_shown(&login).await;
    let cancel = Cancellation::new();
    login.request_code(PHONE.into(), &cancel).await.unwrap();
    assert_eq!(code(task.await.unwrap()), "cancelled");
    assert_eq!(login.state(), AuthState::CodeSent);
}

#[tokio::test]
async fn steps_run_one_at_a_time() {
    let (transport, _, login) = login();
    let (reached, release) = transport.pause_next_call("request_code");
    let first = tokio::spawn({
        let login = login.clone();
        async move { login.request_code(PHONE.into(), &Cancellation::new()).await }
    });
    reached.notified().await;
    let cancel = Cancellation::new();
    let second = login.submit_code(CODE.into(), &cancel);
    tokio::pin!(second);
    assert!(
        tokio::time::timeout(Duration::from_millis(200), &mut second)
            .await
            .is_err(),
        "the code waits for the request before it"
    );
    release.notify_one();
    first.await.unwrap().unwrap();
    assert_eq!(second.await.unwrap(), AuthState::LoggedIn);
}

#[tokio::test]
async fn a_cancelled_request_lets_the_next_one_run() {
    let (transport, _, login) = login();
    let (reached, _release) = transport.pause_next_call("request_code");
    let cancel = Cancellation::new();
    let stuck = tokio::spawn({
        let (login, cancel) = (login.clone(), cancel.clone());
        async move { login.request_code(PHONE.into(), &cancel).await }
    });
    reached.notified().await;
    cancel.cancel();
    assert_eq!(code(stuck.await.unwrap()), "cancelled");
    assert_eq!(login.state(), AuthState::LoggedOut);
    login
        .request_code(PHONE.into(), &Cancellation::new())
        .await
        .unwrap();
    assert_eq!(login.state(), AuthState::CodeSent);
}

#[tokio::test]
async fn the_stored_session_is_checked_at_start() {
    let (transport, _, login) = login();
    let cancel = Cancellation::new();
    assert_eq!(login.check(&cancel).await.unwrap(), AuthState::LoggedOut);
    transport.set_authorized(true);
    assert_eq!(login.check(&cancel).await.unwrap(), AuthState::LoggedIn);
}

/// Fails the way a platform store might, quoting what it was given.
struct FailingStore;

impl SecretStore for FailingStore {
    fn get(&self, _key: &str) -> Result<Option<Vec<u8>>, SecretError> {
        Ok(None)
    }

    fn put(&self, _key: &str, value: &[u8]) -> Result<(), SecretError> {
        Err(SecretError::Io(String::from_utf8_lossy(value).into_owned()))
    }

    fn remove(&self, _key: &str) -> Result<(), SecretError> {
        Ok(())
    }
}

#[tokio::test]
async fn errors_carry_only_a_code_never_what_was_typed_or_stored() {
    let (transport, login) = login_with(Arc::new(FailingStore));
    let quoted = format!("{PHONE} {CODE} {PASSWORD} {HASH}");
    transport.push_code(Err(TgError::Other(quoted)));
    let cancel = Cancellation::new();
    let refused = login.request_code(PHONE.into(), &cancel).await.unwrap_err();
    assert_eq!(
        format!("{refused} {refused:?}"),
        "telegram BridgeError { code: Telegram, retry_after_seconds: None }"
    );
    login.request_code(PHONE.into(), &cancel).await.unwrap();
    let unsaved = login.submit_code(CODE.into(), &cancel).await.unwrap_err();
    assert_eq!(
        format!("{unsaved} {unsaved:?}"),
        "secret_io BridgeError { code: SecretIo, retry_after_seconds: None }"
    );
}

#[tokio::test]
async fn the_exported_object_takes_the_same_steps() {
    let secrets = Arc::new(MemorySecretStore::new());
    let (transport, login) = login_with(secrets);
    transport.push_sign_in(Ok(SignIn::PasswordRequired { hint: None }));
    let login = ffi::Login::wrap(login);
    let cancel = ffi::Cancellation::new();
    assert_eq!(
        login.check(cancel.clone()).await.unwrap(),
        ffi::LoginState::LoggedOut
    );
    login
        .request_code(PHONE.into(), cancel.clone())
        .await
        .unwrap();
    assert_eq!(login.state(), ffi::LoginState::CodeSent);
    assert_eq!(
        login
            .submit_code(CODE.into(), cancel.clone())
            .await
            .unwrap(),
        ffi::LoginState::PasswordRequired { hint: None }
    );
    login
        .submit_password(PASSWORD.into(), cancel)
        .await
        .unwrap();
    assert_eq!(login.state(), ffi::LoginState::LoggedIn);
    assert_eq!(login.qr_url(), None);
}

#[tokio::test]
async fn the_qr_link_is_handed_out_apart_from_the_state() {
    let (_, login) = login_with(Arc::new(MemorySecretStore::new()));
    let login = ffi::Login::wrap(login);
    let cancel = ffi::Cancellation::new();
    let task = tokio::spawn({
        let (login, cancel) = (login.clone(), cancel.clone());
        async move { login.run_qr(cancel).await }
    });
    let url = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(url) = login.qr_url() {
                break url;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("a QR code is shown");
    assert_eq!(url, qr_url(b"token-1"));
    let state = format!("{:?}", login.state());
    assert!(state.starts_with("QrPending") && !state.contains("tg://"));
    cancel.cancel();
    assert!(task.await.unwrap().is_err());
}

#[tokio::test]
async fn the_stored_session_is_gone_before_the_server_answers_the_sign_out() {
    let (transport, secrets, login) = login();
    let cancel = Cancellation::new();
    login.request_code(PHONE.into(), &cancel).await.unwrap();
    login.submit_code(CODE.into(), &cancel).await.unwrap();
    assert!(secrets.get(KEY_SESSION).unwrap().is_some());

    // No network: the app may be closed while this is still waiting.
    transport.never_answer_next_call("log_out");
    let answer = tokio::time::timeout(Duration::from_millis(500), login.log_out(&cancel)).await;

    assert!(answer.is_err());
    assert!(secrets.get(KEY_SESSION).unwrap().is_none());
}

#[tokio::test]
async fn signing_out_forgets_the_stored_session() {
    let (_, secrets, login) = login();
    let cancel = Cancellation::new();
    login.request_code(PHONE.into(), &cancel).await.unwrap();
    login.submit_code(CODE.into(), &cancel).await.unwrap();
    login.log_out(&cancel).await.unwrap();
    assert_eq!(login.state(), AuthState::LoggedOut);
    assert!(secrets.get(KEY_SESSION).unwrap().is_none());
}
