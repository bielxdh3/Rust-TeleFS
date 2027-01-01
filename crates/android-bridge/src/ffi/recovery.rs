//! The UniFFI side of the registry's recovery calls: see `docs/rust/RECOVERY.md`.
//!
//! `secrets` is an app store on the phone only, as the session's: a trusted phone keeps there
//! what it needs to set a new password, and nothing of it is published.

use super::{
    AndroidSecretStore, Cancellation, DriveKeyStore, DriveKeyStoreAdapter, DriveRegistry, Result,
    SecretStoreAdapter,
};
use crate::{drives, runtime};
use std::sync::Arc;
use telefs_core::crypto::KeyStore;
use telefs_telegram::secrets::SecretStore;
use telefs_telegram::transport::Transport;
use zeroize::Zeroizing;

/// The registry's recovery calls, with its transport type erased.
pub(super) trait RecoveryOps {
    fn recovery(
        &self,
        id: &str,
        secrets: &dyn SecretStore,
        cancel: &runtime::Cancellation,
    ) -> Result<drives::Recovery>;
    fn holds_half(&self, id: &str, secrets: &dyn SecretStore) -> Result<bool>;
    fn new_recovery_key(
        &self,
        id: &str,
        store: &dyn KeyStore,
        secrets: &dyn SecretStore,
        password: &str,
        cancel: &runtime::Cancellation,
    ) -> Result<Zeroizing<String>>;
    fn trust_this_phone(
        &self,
        id: &str,
        store: &dyn KeyStore,
        secrets: &dyn SecretStore,
        password: &str,
        on: bool,
        cancel: &runtime::Cancellation,
    ) -> Result<()>;
    fn require_both(
        &self,
        id: &str,
        store: &dyn KeyStore,
        secrets: &dyn SecretStore,
        password: &str,
        on: bool,
        cancel: &runtime::Cancellation,
    ) -> Result<Option<Zeroizing<String>>>;
    fn remove_recovery_key(
        &self,
        id: &str,
        store: &dyn KeyStore,
        password: &str,
        cancel: &runtime::Cancellation,
    ) -> Result<()>;
    fn remove_password(
        &self,
        id: &str,
        store: &dyn KeyStore,
        secrets: &dyn SecretStore,
        password: &str,
        cancel: &runtime::Cancellation,
    ) -> Result<()>;
    fn recover(
        &self,
        id: &str,
        store: &dyn KeyStore,
        secrets: &dyn SecretStore,
        key: Option<&str>,
        new_password: &str,
        cancel: &runtime::Cancellation,
    ) -> Result<bool>;
}

impl<T: Transport> RecoveryOps for drives::Registry<T> {
    fn recovery(
        &self,
        id: &str,
        secrets: &dyn SecretStore,
        cancel: &runtime::Cancellation,
    ) -> Result<drives::Recovery> {
        Ok(drives::Registry::recovery(self, id, secrets, cancel)?)
    }

    fn holds_half(&self, id: &str, secrets: &dyn SecretStore) -> Result<bool> {
        Ok(drives::Registry::holds_half(self, id, secrets)?)
    }

    fn new_recovery_key(
        &self,
        id: &str,
        store: &dyn KeyStore,
        secrets: &dyn SecretStore,
        password: &str,
        cancel: &runtime::Cancellation,
    ) -> Result<Zeroizing<String>> {
        Ok(drives::Registry::new_recovery_key(
            self, id, store, secrets, password, cancel,
        )?)
    }

    fn trust_this_phone(
        &self,
        id: &str,
        store: &dyn KeyStore,
        secrets: &dyn SecretStore,
        password: &str,
        on: bool,
        cancel: &runtime::Cancellation,
    ) -> Result<()> {
        Ok(drives::Registry::trust_this_phone(
            self, id, store, secrets, password, on, cancel,
        )?)
    }

    fn require_both(
        &self,
        id: &str,
        store: &dyn KeyStore,
        secrets: &dyn SecretStore,
        password: &str,
        on: bool,
        cancel: &runtime::Cancellation,
    ) -> Result<Option<Zeroizing<String>>> {
        Ok(drives::Registry::require_both(
            self, id, store, secrets, password, on, cancel,
        )?)
    }

    fn remove_recovery_key(
        &self,
        id: &str,
        store: &dyn KeyStore,
        password: &str,
        cancel: &runtime::Cancellation,
    ) -> Result<()> {
        Ok(drives::Registry::remove_recovery_key(
            self, id, store, password, cancel,
        )?)
    }

    fn remove_password(
        &self,
        id: &str,
        store: &dyn KeyStore,
        secrets: &dyn SecretStore,
        password: &str,
        cancel: &runtime::Cancellation,
    ) -> Result<()> {
        Ok(drives::Registry::remove_password(
            self, id, store, secrets, password, cancel,
        )?)
    }

    fn recover(
        &self,
        id: &str,
        store: &dyn KeyStore,
        secrets: &dyn SecretStore,
        key: Option<&str>,
        new_password: &str,
        cancel: &runtime::Cancellation,
    ) -> Result<bool> {
        Ok(drives::Registry::recover(
            self,
            id,
            store,
            secrets,
            key,
            new_password,
            cancel,
        )?)
    }
}

fn keys(drive_id: &str, store: Arc<dyn DriveKeyStore>) -> DriveKeyStoreAdapter {
    DriveKeyStoreAdapter {
        drive_id: drive_id.to_owned(),
        store,
    }
}

#[uniffi::export]
impl DriveRegistry {
    /// See `Registry::recovery`.
    pub fn recovery(
        &self,
        id: String,
        secrets: Arc<dyn AndroidSecretStore>,
        cancel: Arc<Cancellation>,
    ) -> Result<drives::Recovery> {
        self.0
            .recovery(&id, &SecretStoreAdapter(secrets), &cancel.0)
    }

    /// See `Registry::holds_half`.
    pub fn holds_half(&self, id: String, secrets: Arc<dyn AndroidSecretStore>) -> Result<bool> {
        self.0.holds_half(&id, &SecretStoreAdapter(secrets))
    }

    /// See `Registry::new_recovery_key`. The key is shown once and not kept anywhere.
    pub fn new_recovery_key(
        &self,
        id: String,
        password: String,
        key_store: Arc<dyn DriveKeyStore>,
        secrets: Arc<dyn AndroidSecretStore>,
        cancel: Arc<Cancellation>,
    ) -> Result<String> {
        let password = Zeroizing::new(password);
        let key = self.0.new_recovery_key(
            &id,
            &keys(&id, key_store),
            &SecretStoreAdapter(secrets),
            &password,
            &cancel.0,
        )?;
        Ok(key.as_str().to_owned())
    }

    /// See `Registry::trust_this_phone`.
    pub fn trust_this_phone(
        &self,
        id: String,
        password: String,
        on: bool,
        key_store: Arc<dyn DriveKeyStore>,
        secrets: Arc<dyn AndroidSecretStore>,
        cancel: Arc<Cancellation>,
    ) -> Result<()> {
        let password = Zeroizing::new(password);
        self.0.trust_this_phone(
            &id,
            &keys(&id, key_store),
            &SecretStoreAdapter(secrets),
            &password,
            on,
            &cancel.0,
        )
    }

    /// See `Registry::require_both`.
    pub fn require_both(
        &self,
        id: String,
        password: String,
        on: bool,
        key_store: Arc<dyn DriveKeyStore>,
        secrets: Arc<dyn AndroidSecretStore>,
        cancel: Arc<Cancellation>,
    ) -> Result<Option<String>> {
        let password = Zeroizing::new(password);
        let key = self.0.require_both(
            &id,
            &keys(&id, key_store),
            &SecretStoreAdapter(secrets),
            &password,
            on,
            &cancel.0,
        )?;
        Ok(key.map(|key| key.as_str().to_owned()))
    }

    /// See `Registry::remove_recovery_key`.
    pub fn remove_recovery_key(
        &self,
        id: String,
        password: String,
        key_store: Arc<dyn DriveKeyStore>,
        cancel: Arc<Cancellation>,
    ) -> Result<()> {
        let password = Zeroizing::new(password);
        self.0
            .remove_recovery_key(&id, &keys(&id, key_store), &password, &cancel.0)
    }

    /// See `Registry::remove_password`.
    pub fn remove_password(
        &self,
        id: String,
        password: String,
        key_store: Arc<dyn DriveKeyStore>,
        secrets: Arc<dyn AndroidSecretStore>,
        cancel: Arc<Cancellation>,
    ) -> Result<()> {
        let password = Zeroizing::new(password);
        self.0.remove_password(
            &id,
            &keys(&id, key_store),
            &SecretStoreAdapter(secrets),
            &password,
            &cancel.0,
        )
    }

    /// See `Registry::recover`.
    pub fn recover(
        &self,
        id: String,
        key: Option<String>,
        new_password: String,
        key_store: Arc<dyn DriveKeyStore>,
        secrets: Arc<dyn AndroidSecretStore>,
        cancel: Arc<Cancellation>,
    ) -> Result<bool> {
        let (key, new_password) = (key.map(Zeroizing::new), Zeroizing::new(new_password));
        self.0.recover(
            &id,
            &keys(&id, key_store),
            &SecretStoreAdapter(secrets),
            key.as_ref().map(|key| key.as_str()),
            &new_password,
            &cancel.0,
        )
    }
}
