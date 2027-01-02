//! Signing in, with the same steps as the PC: phone, code and 2FA password, or a QR code.
//!
//! The state machine is [`Auth`]; this adds what the app needs around it. Where the session is
//! kept is the caller's [`SecretStore`].
//!
//! As on the PC, steps run one at a time and a new one first stops a QR code that is waiting.
//!
//! The phone number, code and password are zeroed when the step that got them ends. That covers
//! only the `String` this crate is handed: not the Kotlin `String`, not the buffer UniFFI carries
//! it across in, and not what the Telegram client copies from it.

use crate::error::BridgeError;
use crate::ffi::{AccountInfo, CodeDelivery};
use crate::runtime::{Cancellation, run};
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use telefs_telegram::auth::{Auth, AuthError, AuthState, Clock};
use telefs_telegram::secrets::{ApiCreds, SecretStore};
use telefs_telegram::transport::{CodeInfo, CodeVia, Transport};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

type Result<T> = std::result::Result<T, BridgeError>;

pub struct Login<T> {
    auth: Arc<Auth<T>>,
    transport: Arc<T>,
    /// Held by the step that is running.
    turn: Arc<tokio::sync::Mutex<()>>,
    /// Stops the latest QR code.
    qr: Mutex<CancellationToken>,
}

impl<T: Transport> Login<T> {
    pub fn new(
        transport: Arc<T>,
        creds: ApiCreds,
        secrets: Arc<dyn SecretStore>,
        clock: Clock,
    ) -> Self {
        Self {
            transport: transport.clone(),
            auth: Arc::new(Auth::new(transport, creds, secrets, clock)),
            turn: Arc::default(),
            qr: Mutex::default(),
        }
    }

    pub fn state(&self) -> AuthState {
        self.auth.state()
    }

    pub fn subscribe(&self) -> watch::Receiver<AuthState> {
        self.auth.subscribe()
    }

    /// Ask the server whether the stored session still signs in.
    pub async fn check(&self, cancel: &Cancellation) -> Result<AuthState> {
        let auth = self.auth.clone();
        self.step(cancel, async move { auth.check().await }).await
    }

    /// Who is signed in. Read-only, so it does not wait for a turn.
    pub async fn account(&self, cancel: &Cancellation) -> Result<AccountInfo> {
        let (transport, token) = (self.transport.clone(), cancel.token());
        run(async move {
            tokio::select! {
                biased;
                () = token.cancelled() => Err(BridgeError::from(AuthError::Cancelled)),
                account = transport.account() => account.map_err(BridgeError::from),
            }
        })
        .await
        .map(|(name, phone)| AccountInfo { name, phone })
    }

    /// Returns where the code was sent.
    pub async fn request_code(&self, phone: String, cancel: &Cancellation) -> Result<CodeDelivery> {
        let phone = Zeroizing::new(phone);
        let auth = self.auth.clone();
        self.step(cancel, async move {
            auth.request_code(&phone).await?;
            Ok(delivery(auth.code_info().await))
        })
        .await
    }

    /// Send the pending code again, the next way Telegram offers. Returns where it went.
    pub async fn resend_code(&self, cancel: &Cancellation) -> Result<CodeDelivery> {
        let auth = self.auth.clone();
        self.step(cancel, async move {
            auth.resend_code().await?;
            Ok(delivery(auth.code_info().await))
        })
        .await
    }

    pub async fn submit_code(&self, code: String, cancel: &Cancellation) -> Result<AuthState> {
        let code = Zeroizing::new(code);
        let auth = self.auth.clone();
        self.step(cancel, async move { auth.submit_code(&code).await })
            .await
    }

    pub async fn submit_password(&self, password: String, cancel: &Cancellation) -> Result<()> {
        let password = Zeroizing::new(password);
        let auth = self.auth.clone();
        self.step(cancel, async move { auth.submit_password(&password).await })
            .await
    }

    /// Sign out of Telegram and forget the stored session, even with the server out of reach.
    pub async fn log_out(&self, cancel: &Cancellation) -> Result<()> {
        let auth = self.auth.clone();
        self.step(cancel, async move { auth.logout().await }).await
    }

    /// Show QR codes until one is scanned: signed in, or the state asks for the 2FA password.
    pub async fn run_qr(&self, cancel: &Cancellation) -> Result<()> {
        let token = cancel.token().child_token();
        std::mem::replace(&mut *self.qr(), token.clone()).cancel();
        let (auth, turn) = (self.auth.clone(), self.turn.clone());
        run(async move {
            // Stopped while still waiting: the state now belongs to the step that stopped it.
            let _turn = tokio::select! {
                biased;
                () = token.cancelled() => return Err(AuthError::Cancelled),
                turn = turn.lock() => turn,
            };
            auth.run_qr(&token).await
        })
        .await
    }

    async fn step<R: Send + 'static>(
        &self,
        cancel: &Cancellation,
        action: impl Future<Output = std::result::Result<R, AuthError>> + Send + 'static,
    ) -> Result<R> {
        self.qr().cancel();
        let (turn, token) = (self.turn.clone(), cancel.token());
        run(async move {
            tokio::select! {
                biased;
                () = token.cancelled() => Err(AuthError::Cancelled),
                result = async {
                    let _turn = turn.lock().await;
                    action.await
                } => result,
            }
        })
        .await
    }

    fn qr(&self) -> MutexGuard<'_, CancellationToken> {
        self.qr.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn delivery(info: Option<CodeInfo>) -> CodeDelivery {
    match info.map(|info| info.via) {
        Some(CodeVia::Sms) => CodeDelivery::Sms,
        Some(CodeVia::Call) => CodeDelivery::Call,
        Some(CodeVia::Email) => CodeDelivery::Email,
        Some(CodeVia::EmailSetupSent) => CodeDelivery::EmailSetupSent,
        Some(CodeVia::EmailSetup) => CodeDelivery::EmailSetup,
        _ => CodeDelivery::Phone,
    }
}
