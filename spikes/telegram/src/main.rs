//! Build-only spike: proves the grammers API surface TeleFS needs. No network, no login.
mod api;
mod dpapi;
mod ranges;
mod session;

use std::sync::Arc;
use grammers_client::{Client, SignInError};
use grammers_mtsender::SenderPool;

/// Compile-time proof of the phone/code/2FA flow (never executed here).
#[allow(dead_code)]
async fn phone_login(client: &Client, api_hash: &str, phone: &str, code: &str, pw: &str) -> Result<(), Box<dyn std::error::Error>> {
    let token = client.request_login_code(phone, api_hash).await?;
    match client.sign_in(&token, code).await {
        Ok(_) => {}
        Err(SignInError::PasswordRequired(t)) => { client.check_password(t, pw).await?; } // SRP inside grammers
        Err(e) => return Err(e.into()),
    }
    Ok(())
}

#[allow(dead_code)]
fn wire_up(api_id: i32, saved: &[u8]) -> Result<(Client, SenderPool), Box<dyn std::error::Error>> {
    // saved = DPAPI-decrypted bytes of our own session file (empty => fresh session)
    let sess = Arc::new(if saved.is_empty() { session::MemSession::default() } else { session::MemSession::from_bytes(saved)? });
    let pool = SenderPool::new(sess, api_id); // pool.runner.run() must be spawned; pool.updates carries updateLoginToken
    let client = Client::new(pool.handle.clone());
    Ok((client, pool))
}

fn main() {
    // Session persistence round trip: serialize -> DPAPI protect -> unprotect -> deserialize.
    let s = session::MemSession::default();
    let plain = s.to_bytes();
    let sealed = dpapi::protect(&plain, b"telefs-spike-entropy").expect("protect");
    assert_ne!(sealed, plain);
    assert!(dpapi::unprotect(&sealed, b"wrong-entropy").is_err(), "wrong entropy must fail");
    let back = dpapi::unprotect(&sealed, b"telefs-spike-entropy").expect("unprotect");
    let s2 = session::MemSession::from_bytes(&back).expect("parse");
    assert_eq!(s2.to_bytes().len(), plain.len());
    println!("session: {} bytes plain -> {} bytes DPAPI-sealed -> roundtrip OK", plain.len(), sealed.len());
    println!("upload plan 2 GiB-1: {:?}", ranges::upload_plan(2_097_152_000, false));
    println!("upload plan 2 GiB+1 (non-premium): {:?}", ranges::upload_plan(2_097_152_001, false));
    println!("download plan 1 MiB-1 +2: {:?}", ranges::plan_fetches(1_048_575, 2, 5_000_000));
}
