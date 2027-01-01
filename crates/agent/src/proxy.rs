//! The SOCKS5 proxy: chosen in the window, kept with the other secrets (where the transport reads
//! it on start) and applied at once. The login never leaves in an error or a log line.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;
use telefs_ipc::protocol::{ErrorBody, ErrorCode, Secret};
use telefs_ipc::proxy::{ProxyCheck, ProxyForm, ProxyInfo};
use telefs_telegram::error::TgError;
use telefs_telegram::grammers_impl::GrammersTransport;
use telefs_telegram::proxy::{ProxyError, ProxySettings};
use telefs_telegram::secrets::SecretStore;
use telefs_telegram::transport::Transport;

/// How long Telegram may take to answer before it counts as silent.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(10);

pub type Answer<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// What the connection to Telegram does with a proxy.
pub trait ProxyControl: Send + Sync {
    /// Put every connection behind `settings` at once.
    fn apply(&self, settings: &ProxySettings) -> Result<(), ProxyError>;
    fn test<'a>(&'a self, settings: &'a ProxySettings) -> Answer<'a, Result<(), ProxyError>>;
    /// Whether the connection in use gets an answer from Telegram.
    fn telegram_answers(&self) -> Answer<'_, bool>;
    /// Whether the system says there is internet. Asks no site.
    fn has_internet(&self) -> bool;
}

impl ProxyControl for GrammersTransport {
    fn apply(&self, settings: &ProxySettings) -> Result<(), ProxyError> {
        self.set_proxy(Some(settings))
    }

    fn test<'a>(&'a self, settings: &'a ProxySettings) -> Answer<'a, Result<(), ProxyError>> {
        Box::pin(self.test_proxy(settings))
    }

    fn telegram_answers(&self) -> Answer<'_, bool> {
        Box::pin(async {
            // an error Telegram itself sent is an answer too
            let asked = tokio::time::timeout(ANSWER_TIMEOUT, Transport::is_authorized(self)).await;
            asked.is_ok_and(|answer| !matches!(answer, Err(TgError::Io(_))))
        })
    }

    fn has_internet(&self) -> bool {
        system_has_internet()
    }
}

/// What Windows itself concluded about the connection; `false` where it cannot say.
#[cfg(windows)]
fn system_has_internet() -> bool {
    use windows_sys::Win32::System::LibraryLoader::{
        GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
    };

    /// `NL_NETWORK_CONNECTIVITY_HINT`.
    #[repr(C)]
    #[derive(Default)]
    struct Hint {
        level: i32,
        cost: i32,
        flags: [u8; 3],
    }
    /// `NetworkConnectivityLevelHintInternetAccess`.
    const INTERNET: i32 = 3;
    type Get = unsafe extern "system" fn(*mut Hint) -> u32;

    let library: Vec<u16> = "iphlpapi.dll\0".encode_utf16().collect();
    // SAFETY: the names are nul-terminated, the library is a system one that stays loaded, and
    // the function has the documented signature. Looked up by name so that a Windows without it
    // still starts the agent.
    unsafe {
        let module = LoadLibraryExW(
            library.as_ptr(),
            std::ptr::null_mut(),
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        );
        if module.is_null() {
            return false;
        }
        let Some(found) = GetProcAddress(module, c"GetNetworkConnectivityHint".as_ptr().cast())
        else {
            return false;
        };
        let get = std::mem::transmute::<unsafe extern "system" fn() -> isize, Get>(found);
        let mut hint = Hint::default();
        get(&mut hint) == 0 && hint.level == INTERNET
    }
}

#[cfg(not(windows))]
fn system_has_internet() -> bool {
    false
}

pub(crate) struct Proxy {
    secrets: Arc<dyn SecretStore>,
    control: OnceLock<Arc<dyn ProxyControl>>,
    /// Held from saving to applying, so the two never end apart.
    saving: Mutex<()>,
}

fn refused(code: ErrorCode, message: &str) -> ErrorBody {
    ErrorBody::new(code, message)
}

impl Proxy {
    pub(crate) fn new(secrets: Arc<dyn SecretStore>) -> Self {
        Self {
            secrets,
            control: OnceLock::new(),
            saving: Mutex::new(()),
        }
    }

    pub(crate) fn connect(&self, control: Arc<dyn ProxyControl>) {
        let _ = self.control.set(control);
    }

    fn control(&self) -> Result<&Arc<dyn ProxyControl>, ErrorBody> {
        self.control.get().ok_or_else(|| {
            refused(
                ErrorCode::Unsupported,
                "This connection cannot use a proxy.",
            )
        })
    }

    pub(crate) fn info(&self) -> ProxyInfo {
        match ProxySettings::load(&*self.secrets) {
            Ok(saved) => {
                let saved = saved.unwrap_or_default();
                ProxyInfo {
                    enabled: saved.enabled,
                    host: saved.host,
                    port: saved.port,
                    user: Secret::new(saved.user),
                    has_password: !saved.password.is_empty(),
                }
            }
            // the transport connects nowhere then: shown on, so that it can be switched off
            Err(error) => {
                tracing::warn!("the proxy settings cannot be read: {error}");
                ProxyInfo {
                    enabled: true,
                    ..ProxyInfo::default()
                }
            }
        }
    }

    fn settings(&self, form: ProxyForm) -> ProxySettings {
        let password = match &form.password {
            _ if form.user.expose().is_empty() => String::new(),
            Some(typed) => typed.expose().to_owned(),
            None => ProxySettings::load(&*self.secrets)
                .ok()
                .flatten()
                .map(|saved| saved.password)
                .unwrap_or_default(),
        };
        ProxySettings {
            enabled: form.enabled,
            host: form.host.trim().to_owned(),
            port: form.port,
            user: form.user.expose().to_owned(),
            password,
        }
    }

    pub(crate) fn set(&self, form: ProxyForm) -> Result<(), ErrorBody> {
        form.validate(form.enabled)
            .map_err(|why| refused(ErrorCode::BadRequest, why))?;
        let _saving = self.saving.lock().unwrap_or_else(PoisonError::into_inner);
        let settings = self.settings(form);
        settings.save(&*self.secrets).map_err(|error| {
            tracing::warn!("the proxy settings cannot be saved: {error}");
            refused(ErrorCode::Internal, "Could not save the proxy settings.")
        })?;
        if let Some(control) = self.control.get() {
            control.apply(&settings).map_err(|error| {
                tracing::warn!("the proxy cannot be used: {error}");
                refused(
                    ErrorCode::Internal,
                    "This PC could not start the proxy. Nothing connects to Telegram until it is changed or turned off.",
                )
            })?;
        }
        Ok(())
    }

    pub(crate) async fn test(&self, form: ProxyForm) -> Result<ProxyCheck, ErrorBody> {
        form.validate(true)
            .map_err(|why| refused(ErrorCode::BadRequest, why))?;
        let control = self.control()?;
        let settings = self.settings(form);
        match control.test(&settings).await {
            Ok(()) => Ok(ProxyCheck::Works),
            Err(ProxyError::Unreachable) => Ok(ProxyCheck::Unreachable),
            Err(ProxyError::Login) => Ok(ProxyCheck::Login),
            Err(ProxyError::Refused | ProxyError::NoAnswer) => Ok(ProxyCheck::NoAnswer),
            Err(ProxyError::NoLoopback) => Err(refused(
                ErrorCode::Internal,
                "This PC could not start the proxy test.",
            )),
        }
    }

    /// Internet but no Telegram, with no proxy in use: the moment to recommend one.
    pub(crate) async fn telegram_unreachable(&self) -> bool {
        let Some(control) = self.control.get() else {
            return false;
        };
        !self.info().enabled && control.has_internet() && !control.telegram_answers().await
    }
}
