//! Signing in, with the same steps as the PC: phone, code and 2FA password, or a QR code.
//!
//! The state machine is [`Auth`]; this adds what the app needs around it. Where the session is
//! kept is the caller's [`SecretStore`].

use crate::error::{BridgeError, ErrorCode};
use crate::runtime::Cancellation;
use std::sync::Arc;
use telefs_telegram::auth::{Auth, AuthState, Clock};
use telefs_telegram::secrets::{ApiCreds, SecretStore};
use telefs_telegram::transport::Transport;
use tokio::sync::watch;

type Result<T> = std::result::Result<T, BridgeError>;

pub struct Login<T> {
    auth: Arc<Auth<T>>,
}

impl<T: Transport> Login<T> {
    pub fn new(
        transport: Arc<T>,
        creds: ApiCreds,
        secrets: Arc<dyn SecretStore>,
        clock: Clock,
    ) -> Self {
        Self {
            auth: Arc::new(Auth::new(transport, creds, secrets, clock)),
        }
    }

    pub fn state(&self) -> AuthState {
        self.auth.state()
    }

    pub fn subscribe(&self) -> watch::Receiver<AuthState> {
        self.auth.subscribe()
    }

    pub async fn check(&self, _cancel: &Cancellation) -> Result<AuthState> {
        Err(ErrorCode::WrongState.into())
    }

    pub async fn request_code(&self, _phone: String, _cancel: &Cancellation) -> Result<()> {
        Err(ErrorCode::WrongState.into())
    }

    pub async fn submit_code(&self, _code: String, _cancel: &Cancellation) -> Result<AuthState> {
        Err(ErrorCode::WrongState.into())
    }

    pub async fn submit_password(&self, _password: String, _cancel: &Cancellation) -> Result<()> {
        Err(ErrorCode::WrongState.into())
    }

    pub async fn run_qr(&self, _cancel: &Cancellation) -> Result<()> {
        Err(ErrorCode::WrongState.into())
    }
}
