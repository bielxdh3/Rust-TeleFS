//! What the on-device smoke test needs and the app cannot reach yet: an error, a drive and a
//! sign-in, over in-memory fakes. Only built with the `smoke` feature.

use crate::error::{self, ErrorCode};
use crate::facade;
use crate::ffi::{BridgeError, Drive, Login};
use crate::login;
use std::path::Path;
use std::sync::Arc;
use telefs_core::storage::MemoryStorage;
use telefs_core::volume::VolumeConfig;
use telefs_telegram::auth::Clock;
use telefs_telegram::secrets::{ApiCreds, MemorySecretStore};
use telefs_telegram::testing::FakeTransport;
use telefs_telegram::transport::SignIn;

/// Always fails with `not_found`.
#[uniffi::export]
pub fn probe_error() -> Result<(), BridgeError> {
    Err(error::BridgeError::from(ErrorCode::NotFound).into())
}

/// A drive kept in `root` whose remote side is memory.
#[uniffi::export]
pub fn smoke_drive(root: String) -> Result<Arc<Drive>, BridgeError> {
    let storage = Arc::new(MemoryStorage::new());
    let config = VolumeConfig::default();
    let drive = facade::Drive::open_drive(Path::new(&root), storage, config, None)?;
    Ok(Drive::wrap(drive))
}

/// A sign-in against a fake Telegram: any code is accepted, then 2FA asks for a password.
#[uniffi::export]
pub fn smoke_login() -> Arc<Login> {
    let transport = Arc::new(FakeTransport::new());
    transport.push_sign_in(Ok(SignIn::PasswordRequired {
        hint: Some("smoke".to_owned()),
    }));
    let creds = ApiCreds {
        api_id: 1,
        api_hash: "0".repeat(32),
    };
    let fake = transport.clone();
    let clock: Clock = Arc::new(move || fake.now());
    let secrets = Arc::new(MemorySecretStore::new());
    Login::wrap(login::Login::new(transport, creds, secrets, clock))
}
