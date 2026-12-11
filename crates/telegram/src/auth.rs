//! Login state machine: QR (with refresh and DC migration) and phone -> code -> 2FA, plus logout.
//! It exposes [`AuthState`] through a watch channel for a UI; there is no UI here.

use crate::error::{Action, TgError, classify};
use crate::secrets::ApiCreds;
use crate::secrets::{KEY_SESSION, SecretError, SecretStore};
use crate::transport::{LoginToken, SignIn, Transport};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

/// Renew the QR token this many seconds before it expires.
pub const QR_REFRESH_MARGIN_SECS: i64 = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthState {
    LoggedOut,
    /// Show `url` as a QR code until `expires` (unix seconds); a new state follows on refresh.
    QrPending {
        url: String,
        expires: i64,
    },
    CodeSent,
    PasswordRequired {
        hint: Option<String>,
    },
    LoggedIn,
}

#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    #[error("the phone number is not valid")]
    InvalidPhone,
    #[error("the code is wrong")]
    CodeInvalid,
    #[error("the code expired; request a new one")]
    CodeExpired,
    #[error("the 2FA password is wrong")]
    PasswordInvalid,
    #[error("api_id/api_hash were rejected")]
    InvalidCredentials,
    #[error("too many attempts: wait {0} seconds")]
    FloodWait(u32),
    #[error("not possible in the current state: {0}")]
    WrongState(&'static str),
    #[error("cancelled")]
    Cancelled,
    #[error(transparent)]
    Transport(TgError),
    #[error(transparent)]
    Secrets(#[from] SecretError),
}

fn map_err(e: TgError) -> AuthError {
    let TgError::Rpc { name, value, .. } = &e else {
        return AuthError::Transport(e);
    };
    match (name.as_str(), value) {
        ("PHONE_NUMBER_INVALID" | "PHONE_NUMBER_BANNED" | "PHONE_NUMBER_FLOOD", _) => {
            AuthError::InvalidPhone
        }
        ("PHONE_CODE_INVALID" | "PHONE_CODE_EMPTY", _) => AuthError::CodeInvalid,
        ("PHONE_CODE_EXPIRED", _) => AuthError::CodeExpired,
        ("PASSWORD_HASH_INVALID", _) => AuthError::PasswordInvalid,
        ("API_ID_INVALID" | "API_ID_PUBLISHED_FLOOD", _) => AuthError::InvalidCredentials,
        _ => match classify(&e) {
            Action::Flood(s) => AuthError::FloodWait(s),
            _ => AuthError::Transport(e),
        },
    }
}

fn is_password_needed(e: &TgError) -> bool {
    e.name() == Some("SESSION_PASSWORD_NEEDED")
}

pub type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;

pub fn system_clock() -> Clock {
    Arc::new(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64)
    })
}

pub struct Auth<T> {
    transport: Arc<T>,
    creds: ApiCreds,
    secrets: Arc<dyn SecretStore>,
    clock: Clock,
    state: watch::Sender<AuthState>,
}

fn base64url(b: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut s = String::new();
    for c in b.chunks(3) {
        let n = u32::from(c[0]) << 16
            | u32::from(*c.get(1).unwrap_or(&0)) << 8
            | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..=c.len() {
            s.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    s
}

/// `tg://login?token=...` (unpadded base64url), as required for QR login.
pub fn qr_url(token: &[u8]) -> String {
    format!("tg://login?token={}", base64url(token))
}

impl<T: Transport> Auth<T> {
    pub fn new(
        transport: Arc<T>,
        creds: ApiCreds,
        secrets: Arc<dyn SecretStore>,
        clock: Clock,
    ) -> Self {
        let (state, _) = watch::channel(AuthState::LoggedOut);
        Self {
            transport,
            creds,
            secrets,
            clock,
            state,
        }
    }

    pub fn state(&self) -> AuthState {
        self.state.borrow().clone()
    }

    pub fn subscribe(&self) -> watch::Receiver<AuthState> {
        self.state.subscribe()
    }

    fn set(&self, s: AuthState) {
        self.state.send_replace(s);
    }

    /// Ask the server whether the stored session is still authorized.
    pub async fn check(&self) -> Result<AuthState, AuthError> {
        let ok = self.transport.is_authorized().await.map_err(map_err)?;
        self.set(if ok {
            AuthState::LoggedIn
        } else {
            AuthState::LoggedOut
        });
        Ok(self.state())
    }

    // ----- QR -----

    /// Drive QR login until it succeeds (state `LoggedIn`), needs the 2FA password (state
    /// `PasswordRequired`, then call [`Auth::submit_password`]) or `cancel` fires.
    pub async fn run_qr(&self, cancel: &CancellationToken) -> Result<(), AuthError> {
        loop {
            let mut tok = self
                .transport
                .export_login_token(self.creds.api_id, &self.creds.api_hash)
                .await;
            // Follow data center migrations: the token is imported on the account's DC.
            while let Ok(LoginToken::MigrateTo { dc, token }) = tok {
                tok = self.transport.import_login_token(dc, token).await;
            }
            match tok {
                Ok(LoginToken::Success { .. }) => {
                    self.set(AuthState::LoggedIn);
                    return Ok(());
                }
                Ok(LoginToken::Token { token, expires }) => {
                    self.set(AuthState::QrPending {
                        url: qr_url(&token),
                        expires,
                    });
                    let wait = (expires - (self.clock)() - QR_REFRESH_MARGIN_SECS).max(1) as u64;
                    tokio::select! {
                        biased;
                        () = cancel.cancelled() => {
                            self.set(AuthState::LoggedOut);
                            return Err(AuthError::Cancelled);
                        }
                        () = self.transport.login_token_update() => {}
                        () = tokio::time::sleep(Duration::from_secs(wait)) => {}
                    }
                }
                Ok(LoginToken::MigrateTo { .. }) => unreachable!("handled above"),
                Err(e) if is_password_needed(&e) => {
                    self.set(AuthState::PasswordRequired { hint: None });
                    return Ok(());
                }
                Err(e) => return Err(map_err(e)),
            }
        }
    }

    // ----- phone, code, 2FA -----

    pub async fn request_code(&self, phone: &str) -> Result<(), AuthError> {
        self.transport
            .request_code(phone, &self.creds.api_hash)
            .await
            .map_err(map_err)?;
        self.set(AuthState::CodeSent);
        Ok(())
    }

    pub async fn submit_code(&self, code: &str) -> Result<AuthState, AuthError> {
        if self.state() != AuthState::CodeSent {
            return Err(AuthError::WrongState("no code was requested"));
        }
        match self.transport.sign_in(code.trim()).await {
            Ok(SignIn::Done) => self.set(AuthState::LoggedIn),
            Ok(SignIn::PasswordRequired { hint }) => self.set(AuthState::PasswordRequired { hint }),
            Err(e) if is_password_needed(&e) => {
                self.set(AuthState::PasswordRequired { hint: None })
            }
            Err(e) => {
                let e = map_err(e);
                if matches!(e, AuthError::CodeExpired) {
                    self.set(AuthState::LoggedOut); // a fresh code is needed
                }
                return Err(e);
            }
        }
        Ok(self.state())
    }

    pub async fn submit_password(&self, password: &str) -> Result<(), AuthError> {
        if !matches!(self.state(), AuthState::PasswordRequired { .. }) {
            return Err(AuthError::WrongState("no password is being asked"));
        }
        self.transport
            .check_password(password)
            .await
            .map_err(map_err)?;
        self.set(AuthState::LoggedIn);
        Ok(())
    }

    // ----- logout -----

    /// `auth.logOut` and wipe the stored session. The user's api_id/api_hash are kept.
    /// The local session is wiped even when the server cannot be reached.
    pub async fn logout(&self) -> Result<(), AuthError> {
        let remote = self.transport.log_out().await;
        self.secrets.remove(KEY_SESSION)?;
        self.set(AuthState::LoggedOut);
        remote.map_err(map_err)
    }
}

#[cfg(test)]
mod tests;
