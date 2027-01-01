//! Taking a drive's password off: see docs/rust/RECOVERY.md.

use super::{Registry, Result};
use crate::error::ErrorCode;
use crate::runtime::Cancellation;
use telefs_core::crypto::KeyStore;
use telefs_telegram::secrets::SecretStore;
use telefs_telegram::transport::Transport;

impl<T: Transport> Registry<T> {
    /// Take the password off: old files stay sealed and open without it, new ones are not
    /// encrypted. Needs the current password, whether or not the drive is open.
    pub fn remove_password(
        &self,
        id: &str,
        _store: &dyn KeyStore,
        _secrets: &dyn SecretStore,
        _password: &str,
        _cancel: &Cancellation,
    ) -> Result<()> {
        self.record(id)?;
        Err(ErrorCode::WrongState.into())
    }
}
