use super::*;
use crate::secrets::MemorySecretStore;
use crate::secrets::{SecretError, SecretStore};
use crate::testing::FakeTransport;
use std::time::Duration;
use tokio::time::Instant;

struct Fx {
    t: Arc<FakeTransport>,
    secrets: Arc<MemorySecretStore>,
    auth: Arc<Auth<FakeTransport>>,
}

fn fx() -> Fx {
    let t = Arc::new(FakeTransport::new());
    let secrets = Arc::new(MemorySecretStore::new());
    let creds = ApiCreds {
        api_id: 12345,
        api_hash: "0123456789abcdef0123456789abcdef".into(),
    };
    let t2 = t.clone();
    let clock: Clock = Arc::new(move || t2.now());
    let auth = Arc::new(Auth::new(t.clone(), creds, secrets.clone(), clock));
    Fx { t, secrets, auth }
}

fn token(n: u8, expires: i64) -> TgResult {
    Ok(LoginToken::Token {
        token: vec![n; 3],
        expires,
    })
}
type TgResult = Result<LoginToken, TgError>;

#[tokio::test]
async fn a_login_code_can_be_sent_again_another_way() {
    use crate::transport::{CodeInfo, CodeVia};

    let f = fx();
    f.t.set_code_info(CodeInfo {
        via: CodeVia::App,
        next: Some(CodeVia::Sms),
        wait_secs: 60,
    });
    assert!(f.auth.resend_code().await.is_err(), "no code was asked for");
    assert_eq!(f.auth.code_info().await, None);
    f.auth.request_code("+5511999999999").await.unwrap();
    assert_eq!(f.auth.code_info().await.map(|i| i.via), Some(CodeVia::App));
    f.auth.resend_code().await.unwrap();
    assert_eq!(
        f.auth.code_info().await,
        Some(CodeInfo {
            via: CodeVia::Sms,
            next: None,
            wait_secs: 0,
        })
    );
    assert_eq!(f.t.calls("resend_code"), 1);
    assert_eq!(f.auth.state(), AuthState::CodeSent);
}

#[tokio::test]
async fn a_required_login_email_is_set_up_before_the_code() {
    use crate::transport::{CodeInfo, CodeVia};

    let f = fx();
    f.t.set_code_info(CodeInfo {
        via: CodeVia::EmailSetup,
        next: None,
        wait_secs: 0,
    });
    assert!(f.auth.send_login_email("a@b.example").await.is_err());
    f.auth.request_code("+5511999999999").await.unwrap();
    f.auth.send_login_email(" a@b.example ").await.unwrap();
    assert_eq!(
        f.auth.code_info().await.map(|i| i.via),
        Some(CodeVia::EmailSetupSent)
    );
    f.auth.confirm_login_email("123456").await.unwrap();
    assert_eq!(
        f.auth.code_info().await.map(|i| i.via),
        Some(CodeVia::Email)
    );
    assert_eq!(f.auth.state(), AuthState::CodeSent);
}

fn rpc(code: i32, name: &str, v: Option<u32>) -> TgError {
    TgError::rpc(code, name, v)
}

#[test]
fn qr_url_is_unpadded_base64url() {
    assert_eq!(qr_url(b"\xfb\xff\xfe"), "tg://login?token=-__-");
    assert_eq!(qr_url(b"a"), "tg://login?token=YQ");
}

#[tokio::test(start_paused = true)]
async fn qr_login_ends_when_the_scan_update_arrives() {
    let f = fx();
    f.t.push_export(token(1, f.t.now() + 30));
    f.t.push_export(Ok(LoginToken::Success { dc: Some(2) }));
    let (a, cancel) = (f.auth.clone(), CancellationToken::new());
    let task = tokio::spawn(async move { a.run_qr(&cancel).await });
    tokio::task::yield_now().await;
    assert_eq!(
        f.auth.state(),
        AuthState::QrPending {
            url: qr_url(&[1; 3]),
            expires: f.t.now() + 30
        }
    );
    f.t.trigger_login_update();
    task.await.unwrap().unwrap();
    assert_eq!(f.auth.state(), AuthState::LoggedIn);
    assert!(f.t.is_authorized_for_test());
}

#[tokio::test(start_paused = true)]
async fn qr_token_is_refreshed_before_it_expires() {
    let f = fx();
    let start = Instant::now();
    f.t.push_export(token(1, f.t.now() + 30));
    f.t.push_export(token(2, f.t.now() + 60)); // the fake clock does not move; server says +60
    f.t.push_export(Ok(LoginToken::Success { dc: None }));
    let cancel = CancellationToken::new();
    let mut rx = f.auth.subscribe();
    let a = f.auth.clone();
    let task = tokio::spawn(async move { a.run_qr(&cancel).await });
    let mut urls = vec![];
    while f.auth.state() != AuthState::LoggedIn {
        rx.changed().await.unwrap();
        if let AuthState::QrPending { url, .. } = rx.borrow_and_update().clone() {
            urls.push(url);
        }
    }
    task.await.unwrap().unwrap();
    assert_eq!(
        urls,
        [qr_url(&[1; 3]), qr_url(&[2; 3])],
        "a new QR is published on refresh"
    );
    // first wait: 30 - 5 margin; second wait: 60 - 5 margin
    assert!(start.elapsed() >= Duration::from_secs(25 + 55));
    assert_eq!(f.t.calls("export_login_token"), 3);
}

#[tokio::test(start_paused = true)]
async fn qr_follows_a_dc_migration() {
    let f = fx();
    f.t.push_export(Ok(LoginToken::MigrateTo {
        dc: 4,
        token: vec![9],
    }));
    f.t.push_import(Ok(LoginToken::Success { dc: Some(4) }));
    f.auth.run_qr(&CancellationToken::new()).await.unwrap();
    assert_eq!(f.auth.state(), AuthState::LoggedIn);
    assert_eq!(f.t.calls("import_login_token"), 1);
}

#[tokio::test(start_paused = true)]
async fn qr_with_two_factor_asks_for_the_password() {
    let f = fx();
    f.t.push_export(Err(rpc(401, "SESSION_PASSWORD_NEEDED", None)));
    f.auth.run_qr(&CancellationToken::new()).await.unwrap();
    assert_eq!(f.auth.state(), AuthState::PasswordRequired { hint: None });
    f.t.push_password(Err(rpc(400, "PASSWORD_HASH_INVALID", None)));
    assert!(matches!(
        f.auth.submit_password("bad").await,
        Err(AuthError::PasswordInvalid)
    ));
    assert!(
        matches!(f.auth.state(), AuthState::PasswordRequired { .. }),
        "stays so the user can retry"
    );
    f.auth.submit_password("good").await.unwrap();
    assert_eq!(f.auth.state(), AuthState::LoggedIn);
}

#[tokio::test(start_paused = true)]
async fn qr_can_be_cancelled() {
    let f = fx();
    let cancel = CancellationToken::new();
    let (a, c) = (f.auth.clone(), cancel.clone());
    let task = tokio::spawn(async move { a.run_qr(&c).await });
    tokio::task::yield_now().await;
    cancel.cancel();
    assert!(matches!(task.await.unwrap(), Err(AuthError::Cancelled)));
    assert_eq!(f.auth.state(), AuthState::LoggedOut);
}

#[tokio::test]
async fn qr_flood_wait_is_reported() {
    let f = fx();
    f.t.push_export(Err(rpc(420, "FLOOD_WAIT", Some(42))));
    assert!(matches!(
        f.auth.run_qr(&CancellationToken::new()).await,
        Err(AuthError::FloodWait(42))
    ));
}

#[tokio::test]
async fn phone_code_flow_with_error_states() {
    let f = fx();
    assert!(matches!(
        f.auth.submit_code("1").await,
        Err(AuthError::WrongState(_))
    ));
    f.t.push_code(Err(rpc(400, "PHONE_NUMBER_INVALID", None)));
    assert!(matches!(
        f.auth.request_code("+0").await,
        Err(AuthError::InvalidPhone)
    ));
    f.t.push_code(Err(rpc(420, "FLOOD_WAIT", Some(30))));
    assert!(matches!(
        f.auth.request_code("+1").await,
        Err(AuthError::FloodWait(30))
    ));
    f.auth.request_code("+5511999999999").await.unwrap();
    assert_eq!(f.auth.state(), AuthState::CodeSent);
    f.t.push_sign_in(Err(rpc(400, "PHONE_CODE_INVALID", None)));
    assert!(matches!(
        f.auth.submit_code("000").await,
        Err(AuthError::CodeInvalid)
    ));
    assert_eq!(f.auth.state(), AuthState::CodeSent, "the user can retry");
    f.t.push_sign_in(Err(rpc(400, "PHONE_CODE_EXPIRED", None)));
    assert!(matches!(
        f.auth.submit_code("111").await,
        Err(AuthError::CodeExpired)
    ));
    assert_eq!(f.auth.state(), AuthState::LoggedOut, "a new code is needed");
    f.auth.request_code("+5511999999999").await.unwrap();
    assert_eq!(
        f.auth.submit_code(" 12345 ").await.unwrap(),
        AuthState::LoggedIn
    );
}

#[tokio::test]
async fn phone_flow_with_two_factor_password() {
    let f = fx();
    f.auth.request_code("+1").await.unwrap();
    f.t.push_sign_in(Ok(SignIn::PasswordRequired {
        hint: Some("pet".into()),
    }));
    assert_eq!(
        f.auth.submit_code("1").await.unwrap(),
        AuthState::PasswordRequired {
            hint: Some("pet".into())
        }
    );
    f.t.push_password(Err(rpc(400, "PASSWORD_HASH_INVALID", None)));
    assert!(matches!(
        f.auth.submit_password("x").await,
        Err(AuthError::PasswordInvalid)
    ));
    f.auth.submit_password("right").await.unwrap();
    assert_eq!(f.auth.state(), AuthState::LoggedIn);
    // the server may also signal the need for a password as an error
    let g = fx();
    g.auth.request_code("+1").await.unwrap();
    g.t.push_sign_in(Err(rpc(401, "SESSION_PASSWORD_NEEDED", None)));
    assert_eq!(
        g.auth.submit_code("1").await.unwrap(),
        AuthState::PasswordRequired { hint: None }
    );
}

#[tokio::test]
async fn invalid_credentials_are_reported() {
    let f = fx();
    f.t.push_code(Err(rpc(400, "API_ID_INVALID", None)));
    assert!(matches!(
        f.auth.request_code("+1").await,
        Err(AuthError::InvalidCredentials)
    ));
}

#[tokio::test]
async fn check_reflects_server_authorization() {
    let f = fx();
    assert_eq!(f.auth.check().await.unwrap(), AuthState::LoggedOut);
    f.t.set_authorized(true);
    assert_eq!(f.auth.check().await.unwrap(), AuthState::LoggedIn);
}

#[tokio::test(start_paused = true)]
async fn a_session_check_that_gets_no_reply_times_out_and_reports_the_stall() {
    let f = fx();
    f.t.never_answer_next_call("is_authorized");
    let auth = f.auth.clone();
    let check = tokio::spawn(async move { auth.check().await });
    tokio::task::yield_now().await;
    assert!(
        !check.is_finished(),
        "the fake Telegram call should be stalled"
    );

    tokio::time::advance(Duration::from_secs(30)).await;
    tokio::task::yield_now().await;
    assert!(
        check.is_finished(),
        "startup must not wait for Telegram to reset a stalled session check"
    );
    assert!(matches!(
        check.await.unwrap(),
        Err(AuthError::SessionCheckTimeout(_))
    ));
    assert_eq!(f.t.main_stalls(), 1);
}

#[tokio::test]
async fn logout_wipes_the_session_even_if_the_server_is_unreachable() {
    let f = fx();
    f.secrets.put(KEY_SESSION, b"auth-key").unwrap();
    ApiCreds {
        api_id: 12345,
        api_hash: "0123456789abcdef0123456789abcdef".into(),
    }
    .save(&*f.secrets)
    .unwrap();
    f.t.set_authorized(true);
    f.auth.check().await.unwrap();
    f.auth.logout().await.unwrap();
    assert!(f.t.was_logged_out());
    assert_eq!(f.secrets.get(KEY_SESSION).unwrap(), None);
    assert!(
        ApiCreds::load(&*f.secrets).unwrap().is_some(),
        "the user's api credentials stay"
    );
    assert_eq!(f.auth.state(), AuthState::LoggedOut);

    f.secrets.put(KEY_SESSION, b"auth-key").unwrap();
    f.t.fail_next("log_out", 1, TgError::Io("offline".into()));
    assert!(f.auth.logout().await.is_err());
    assert_eq!(
        f.secrets.get(KEY_SESSION).unwrap(),
        None,
        "local wipe happens regardless"
    );
}

#[tokio::test(start_paused = true)]
async fn the_session_is_stored_after_every_way_of_logging_in() {
    // QR
    let f = fx();
    f.t.push_export(Ok(LoginToken::Success { dc: None }));
    f.auth.run_qr(&CancellationToken::new()).await.unwrap();
    assert_eq!(
        f.secrets.get(KEY_SESSION).unwrap().unwrap(),
        b"fake-session-bytes"
    );
    // phone + code
    let f = fx();
    f.auth.request_code("+1").await.unwrap();
    assert_eq!(
        f.secrets.get(KEY_SESSION).unwrap(),
        None,
        "nothing is stored before login"
    );
    f.auth.submit_code("1").await.unwrap();
    assert!(f.secrets.get(KEY_SESSION).unwrap().is_some());
    // 2FA
    let f = fx();
    f.auth.request_code("+1").await.unwrap();
    f.t.push_sign_in(Ok(SignIn::PasswordRequired { hint: None }));
    f.auth.submit_code("1").await.unwrap();
    assert_eq!(f.secrets.get(KEY_SESSION).unwrap(), None);
    f.auth.submit_password("pw").await.unwrap();
    assert!(f.secrets.get(KEY_SESSION).unwrap().is_some());
    // an already authorized stored session
    let f = fx();
    f.t.set_authorized(true);
    f.auth.check().await.unwrap();
    assert!(f.secrets.get(KEY_SESSION).unwrap().is_some());
}

#[tokio::test]
async fn data_center_migration_is_bounded() {
    let f = fx();
    f.t.push_export(Ok(LoginToken::MigrateTo {
        dc: 4,
        token: vec![1],
    }));
    for _ in 0..10 {
        f.t.push_import(Ok(LoginToken::MigrateTo {
            dc: 5,
            token: vec![1],
        }));
    }
    let e = f.auth.run_qr(&CancellationToken::new()).await.unwrap_err();
    assert!(matches!(e, AuthError::Transport(_)), "{e}");
    assert_eq!(
        f.t.calls("import_login_token"),
        u64::from(MAX_DC_MIGRATIONS)
    );

    let g = fx();
    g.t.push_export(Ok(LoginToken::MigrateTo {
        dc: 0,
        token: vec![1],
    }));
    assert!(g.auth.run_qr(&CancellationToken::new()).await.is_err());
    assert_eq!(
        g.t.calls("import_login_token"),
        0,
        "nonsense data centers are not contacted"
    );
}

#[tokio::test(start_paused = true)]
async fn an_unscanned_qr_gives_up_after_a_bounded_number_of_refreshes() {
    let f = fx();
    let e = f.auth.run_qr(&CancellationToken::new()).await.unwrap_err();
    assert!(matches!(e, AuthError::QrTimeout), "{e}");
    assert_eq!(
        f.t.calls("export_login_token"),
        u64::from(QR_MAX_REFRESHES) + 1
    );
    assert_eq!(f.auth.state(), AuthState::LoggedOut);
}

#[tokio::test(start_paused = true)]
async fn cancel_also_interrupts_a_slow_export() {
    let f = fx();
    f.t.set_latency(Duration::from_secs(600));
    let cancel = CancellationToken::new();
    let (a, c) = (f.auth.clone(), cancel.clone());
    let start = Instant::now();
    let task = tokio::spawn(async move { a.run_qr(&c).await });
    tokio::time::sleep(Duration::from_secs(1)).await;
    cancel.cancel();
    assert!(matches!(task.await.unwrap(), Err(AuthError::Cancelled)));
    assert!(start.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn phone_flood_is_a_rate_limit_not_a_bad_number() {
    let f = fx();
    f.t.push_code(Err(rpc(400, "PHONE_NUMBER_FLOOD", None)));
    assert!(matches!(
        f.auth.request_code("+1").await,
        Err(AuthError::TooManyRequests)
    ));
}

struct NoRemove(MemorySecretStore);
impl SecretStore for NoRemove {
    fn get(&self, k: &str) -> Result<Option<Vec<u8>>, SecretError> {
        self.0.get(k)
    }
    fn put(&self, k: &str, v: &[u8]) -> Result<(), SecretError> {
        self.0.put(k, v)
    }
    fn remove(&self, _: &str) -> Result<(), SecretError> {
        Err(SecretError::Io("disk error".into()))
    }
}

#[tokio::test]
async fn logout_reports_logged_out_even_if_the_wipe_fails() {
    let t = Arc::new(FakeTransport::new());
    let creds = ApiCreds {
        api_id: 12345,
        api_hash: "0123456789abcdef0123456789abcdef".into(),
    };
    let auth = Auth::new(
        t.clone(),
        creds,
        Arc::new(NoRemove(MemorySecretStore::new())),
        system_clock(),
    );
    t.set_authorized(true);
    auth.check().await.unwrap();
    assert!(auth.logout().await.is_err(), "the failed wipe is reported");
    assert_eq!(
        auth.state(),
        AuthState::LoggedOut,
        "the account is logged out on the server"
    );
}

#[test]
fn debug_output_never_shows_tokens_or_references() {
    let st = AuthState::QrPending {
        url: "tg://login?token=SECRETTOKEN".into(),
        expires: 5,
    };
    assert!(!format!("{st:?}").contains("SECRETTOKEN"));
    let lt = LoginToken::Token {
        token: b"SECRETTOKEN".to_vec(),
        expires: 1,
    };
    assert!(!format!("{lt:?}").contains("SECRET") && !format!("{lt:?}").contains("83, 69"));
    let m = LoginToken::MigrateTo {
        dc: 2,
        token: vec![83, 69, 67],
    };
    assert!(!format!("{m:?}").contains("83, 69"));
    let doc = crate::transport::DocRef {
        photo_size: None,
        id: 1,
        access_hash: 777_888,
        file_reference: vec![9, 9, 9, 42],
        dc: 2,
        size: 3,
    };
    let shown = format!("{doc:?}");
    assert!(
        !shown.contains("777888") && !shown.contains("42"),
        "{shown}"
    );
}
