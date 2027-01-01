//! The UniFFI shell: what Kotlin sees. Each object forwards to [`crate::facade`], with the remote
//! storage type erased because bindings cannot be generic.
//!
//! Kotlin does not cancel a Rust call by cancelling its coroutine: the app has to call
//! [`Cancellation::cancel`]. The calls that are not `suspend` touch the SQLite catalog, so the app
//! makes them off the main thread.

mod recovery;
mod transfer;
mod versions;

pub use transfer::{LocalFile, TransferProgress};
pub use versions::{VersionItem, VersionSettings};

use crate::{drives, error, facade, login, runtime, uploads};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use telefs_core::catalog;
use telefs_core::crypto::KeyStore;
use telefs_core::error::CoreError;
use telefs_core::storage::RemoteStorage;
use telefs_telegram::auth::AuthState;
use telefs_telegram::secrets::{SecretError, SecretStore as TelegramSecretStore};
use telefs_telegram::transport::Transport;
use zeroize::Zeroizing;

#[cfg(feature = "grammers")]
use telefs_telegram::grammers_impl::{GrammersTransport, MemSession};
#[cfg(feature = "grammers")]
use telefs_telegram::secrets::ApiCreds;

#[uniffi::export]
pub fn bridge_version() -> String {
    env!("CARGO_PKG_VERSION").to_owned()
}

/// Kotlin's `BridgeException.Failed`; `code` is [`error::ErrorCode::as_str`].
#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum BridgeError {
    #[error("{code}")]
    Failed {
        code: String,
        retry_after_seconds: Option<u32>,
    },
}

impl From<error::BridgeError> for BridgeError {
    fn from(error: error::BridgeError) -> Self {
        Self::Failed {
            code: error.code.as_str().to_owned(),
            retry_after_seconds: error.retry_after_seconds,
        }
    }
}

type Result<T> = std::result::Result<T, BridgeError>;

/// Where Telegram sent the sign-in code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CodeDelivery {
    /// Another signed-in app.
    Phone,
    Sms,
    Call,
    Email,
    EmailSetupSent,
    /// No code yet: the account has to add a login e-mail first.
    EmailSetup,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum NodeKind {
    Folder,
    File,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct Node {
    pub id: u64,
    pub parent: Option<u64>,
    pub name: String,
    pub kind: NodeKind,
    pub size: u64,
    pub mtime_ms: i64,
}

impl From<catalog::Node> for Node {
    fn from(node: catalog::Node) -> Self {
        Self {
            id: node.id,
            parent: node.parent,
            name: node.name,
            kind: match node.kind {
                catalog::NodeKind::Dir => NodeKind::Folder,
                catalog::NodeKind::File => NodeKind::File,
            },
            size: node.size,
            mtime_ms: node.mtime_ms,
        }
    }
}

/// Cancels the calls it was given to. Once cancelled it stays cancelled.
#[derive(Default, uniffi::Object)]
pub struct Cancellation(runtime::Cancellation);

#[uniffi::export]
impl Cancellation {
    #[uniffi::constructor]
    pub fn new() -> Arc<Self> {
        Arc::default()
    }

    pub fn cancel(&self) {
        self.0.cancel();
    }

    /// Stop a send so that it can go on later: what it sent is kept.
    pub fn pause(&self) {
        self.0.pause();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum UploadState {
    Queued,
    Sending,
    Paused,
    /// Paused, while a large part already on the wire is still being sent.
    Pausing,
    Confirmed,
    Failed,
    /// Waits for [`Drive::resolve_unverified`].
    Unverified,
}

/// One upload; pass `id` and `publication_id` back to act on it.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct Upload {
    pub id: u64,
    pub publication_id: Vec<u8>,
    pub name: String,
    pub size: u64,
    pub bytes_sent: u64,
    pub state: UploadState,
}

impl From<uploads::Upload> for Upload {
    fn from(upload: uploads::Upload) -> Self {
        Self {
            id: upload.id,
            publication_id: upload.publication_id.to_vec(),
            name: upload.name,
            size: upload.size,
            bytes_sent: upload.bytes_sent,
            state: match upload.state {
                uploads::UploadState::Queued => UploadState::Queued,
                uploads::UploadState::Sending => UploadState::Sending,
                uploads::UploadState::Paused => UploadState::Paused,
                uploads::UploadState::Pausing => UploadState::Pausing,
                uploads::UploadState::Confirmed => UploadState::Confirmed,
                uploads::UploadState::Failed => UploadState::Failed,
                uploads::UploadState::Unverified => UploadState::Unverified,
            },
        }
    }
}

/// One file in the recycle bin. `path` is where it was, relative to the drive.
#[derive(uniffi::Record)]
pub struct AccountInfo {
    pub name: String,
    pub phone: String,
}

#[derive(uniffi::Record)]
pub struct TrashItem {
    pub id: u64,
    pub path: String,
    pub size: u64,
    pub deleted_ms: i64,
}

/// The app's own conditions for sending, such as the network or the battery.
#[uniffi::export(with_foreign)]
pub trait UploadGate: Send + Sync {
    /// Asked before each upload pass.
    fn may_send(&self) -> bool;
}

/// Bytes that are no publication identity become one that no upload has.
fn publication(id: &[u8]) -> [u8; 16] {
    id.try_into().unwrap_or_default()
}

type Pending<'a, T> = Pin<Box<dyn Future<Output = Result<T>> + Send + 'a>>;

trait DriveOps: transfer::TransferOps + versions::VersionOps {
    fn stat(&self, id: u64) -> Result<Node>;
    fn uid(&self, id: u64) -> Result<String>;
    fn by_uid(&self, uid: &str) -> Result<Node>;
    fn list_children(&self, id: u64, offset: u32, limit: u32) -> Result<Vec<Node>>;
    fn mkdir(&self, parent: u64, name: &str) -> Result<Node>;
    fn rename(&self, id: u64, new_parent: u64, new_name: &str) -> Result<Node>;
    fn delete(&self, id: u64) -> Result<()>;
    fn delete_tree(&self, id: u64, cancel: &runtime::Cancellation) -> Result<()>;
    fn trash(&self) -> Result<Vec<TrashItem>>;
    fn restore(&self, id: u64) -> Result<Node>;
    fn empty_trash(&self) -> Result<u64>;
    fn purge(&self, id: u64) -> Result<()>;
    fn open(&self, id: u64) -> Result<Arc<OpenFile>>;
    fn create_file(&self, parent: u64, name: &str) -> Result<Arc<OpenFile>>;
    fn uploads(&self, day_start_ms: i64) -> Result<Vec<Upload>>;
    fn pause_upload(&self, id: u64, publication_id: &[u8]) -> Result<bool>;
    fn resume_upload(&self, id: u64, publication_id: &[u8]) -> Result<bool>;
    fn cancel_upload(&self, id: u64, publication_id: &[u8]) -> Result<bool>;
    fn resolve_unverified(&self, id: u64, keep: bool) -> Result<()>;
    fn run_uploads<'a>(
        &'a self,
        gate: Arc<dyn UploadGate>,
        cancel: &'a runtime::Cancellation,
    ) -> Pending<'a, bool>;
    fn stop_uploads<'a>(&'a self) -> Pending<'a, u64>;
    fn ram_only_uploads(&self) -> Result<u64>;
    fn next_upload_due(&self) -> Result<Option<i64>>;
    fn pause_all_uploads(&self) -> Result<u64>;
    fn resume_all_uploads(&self) -> Result<u64>;
    fn retry_failed_uploads(&self) -> Result<u64>;
}

impl<S: RemoteStorage> DriveOps for facade::Drive<S> {
    fn stat(&self, id: u64) -> Result<Node> {
        Ok(self.stat(id)?.into())
    }

    fn uid(&self, id: u64) -> Result<String> {
        Ok(self.uid(id)?)
    }

    fn by_uid(&self, uid: &str) -> Result<Node> {
        Ok(self.by_uid(uid)?.into())
    }

    fn list_children(&self, id: u64, offset: u32, limit: u32) -> Result<Vec<Node>> {
        let page = self.list_children(id, offset, limit)?;
        Ok(page.into_iter().map(Node::from).collect())
    }

    fn mkdir(&self, parent: u64, name: &str) -> Result<Node> {
        Ok(self.mkdir(parent, name)?.into())
    }

    fn rename(&self, id: u64, new_parent: u64, new_name: &str) -> Result<Node> {
        Ok(self.rename(id, new_parent, new_name)?.into())
    }

    fn delete(&self, id: u64) -> Result<()> {
        Ok(self.delete(id)?)
    }

    fn delete_tree(&self, id: u64, cancel: &runtime::Cancellation) -> Result<()> {
        Ok(self.delete_tree(id, cancel)?)
    }

    fn trash(&self) -> Result<Vec<TrashItem>> {
        let entries = self.trash()?.into_iter();
        Ok(entries
            .map(|entry| TrashItem {
                id: entry.id,
                path: entry.path,
                size: entry.size,
                deleted_ms: entry.deleted_ms,
            })
            .collect())
    }

    fn restore(&self, id: u64) -> Result<Node> {
        Ok(self.restore(id)?.into())
    }

    fn empty_trash(&self) -> Result<u64> {
        Ok(self.empty_trash()?)
    }

    fn purge(&self, id: u64) -> Result<()> {
        Ok(self.purge(id)?)
    }

    fn open(&self, id: u64) -> Result<Arc<OpenFile>> {
        Ok(OpenFile::wrap(self.open(id)?))
    }

    fn create_file(&self, parent: u64, name: &str) -> Result<Arc<OpenFile>> {
        Ok(OpenFile::wrap(self.create_file(parent, name)?))
    }

    fn uploads(&self, day_start_ms: i64) -> Result<Vec<Upload>> {
        let uploads = self.uploads(day_start_ms)?;
        Ok(uploads.into_iter().map(Upload::from).collect())
    }

    fn pause_upload(&self, id: u64, publication_id: &[u8]) -> Result<bool> {
        Ok(self.pause_upload(id, publication(publication_id))?)
    }

    fn resume_upload(&self, id: u64, publication_id: &[u8]) -> Result<bool> {
        Ok(self.resume_upload(id, publication(publication_id))?)
    }

    fn cancel_upload(&self, id: u64, publication_id: &[u8]) -> Result<bool> {
        Ok(self.cancel_upload(id, publication(publication_id))?)
    }

    fn resolve_unverified(&self, id: u64, keep: bool) -> Result<()> {
        Ok(self.resolve_unverified(id, keep)?)
    }

    fn run_uploads<'a>(
        &'a self,
        gate: Arc<dyn UploadGate>,
        cancel: &'a runtime::Cancellation,
    ) -> Pending<'a, bool> {
        Box::pin(async move { Ok(self.run_uploads(|| gate.may_send(), cancel).await?) })
    }

    fn stop_uploads<'a>(&'a self) -> Pending<'a, u64> {
        Box::pin(async move { Ok(self.stop_uploads().await?) })
    }

    fn ram_only_uploads(&self) -> Result<u64> {
        Ok(self.ram_only_uploads()?)
    }

    fn next_upload_due(&self) -> Result<Option<i64>> {
        Ok(self.next_upload_due()?)
    }

    fn pause_all_uploads(&self) -> Result<u64> {
        Ok(self.pause_all_uploads()?)
    }

    fn resume_all_uploads(&self) -> Result<u64> {
        Ok(self.resume_all_uploads()?)
    }

    fn retry_failed_uploads(&self) -> Result<u64> {
        Ok(self.retry_failed_uploads()?)
    }
}

/// One open drive. Kotlin gets one from [`DriveRegistry::open`] or
/// [`DriveRegistry::open_encrypted`], reached through `AndroidBackend::drives`.
#[derive(uniffi::Object)]
pub struct Drive(Box<dyn DriveOps>);

impl Drive {
    pub fn wrap<S: RemoteStorage>(drive: facade::Drive<S>) -> Arc<Self> {
        Arc::new(Self(Box::new(drive)))
    }
}

#[uniffi::export]
impl Drive {
    pub fn stat(&self, id: u64) -> Result<Node> {
        self.0.stat(id)
    }

    /// What names this node for good, the same on every device sharing the drive (ids are not).
    pub fn uid(&self, id: u64) -> Result<String> {
        self.0.uid(id)
    }

    pub fn by_uid(&self, uid: String) -> Result<Node> {
        self.0.by_uid(&uid)
    }

    /// At most `limit` children from position `offset`, in name order. A short page is the last.
    pub fn list_children(&self, id: u64, offset: u32, limit: u32) -> Result<Vec<Node>> {
        self.0.list_children(id, offset, limit)
    }

    pub fn mkdir(&self, parent: u64, name: String) -> Result<Node> {
        self.0.mkdir(parent, &name)
    }

    /// Rename or move. Never replaces what is already at the destination.
    pub fn rename(&self, id: u64, new_parent: u64, new_name: String) -> Result<Node> {
        self.0.rename(id, new_parent, &new_name)
    }

    /// Delete a file or an empty folder.
    pub fn delete(&self, id: u64) -> Result<()> {
        self.0.delete(id)
    }

    /// Delete a folder with everything in it: ask the user first. It stops at the first failure or
    /// cancellation, leaving what it had not deleted yet.
    pub fn delete_tree(&self, id: u64, cancel: Arc<Cancellation>) -> Result<()> {
        self.0.delete_tree(id, &cancel.0)
    }

    /// The files in the recycle bin.
    pub fn trash(&self) -> Result<Vec<TrashItem>> {
        self.0.trash()
    }

    /// Put a file of the recycle bin back where it was, under a free name.
    pub fn restore(&self, id: u64) -> Result<Node> {
        self.0.restore(id)
    }

    /// Delete everything in the recycle bin for good: ask the user first.
    pub fn empty_trash(&self) -> Result<u64> {
        self.0.empty_trash()
    }

    /// Delete a file without keeping it, for one the user never had, such as half a copy.
    pub fn purge(&self, id: u64) -> Result<()> {
        self.0.purge(id)
    }

    pub fn open(&self, id: u64) -> Result<Arc<OpenFile>> {
        self.0.open(id)
    }

    pub fn create_file(&self, parent: u64, name: String) -> Result<Arc<OpenFile>> {
        self.0.create_file(parent, &name)
    }

    /// Every unfinished upload, and those confirmed since `day_start_ms` (unix milliseconds).
    pub fn uploads(&self, day_start_ms: i64) -> Result<Vec<Upload>> {
        self.0.uploads(day_start_ms)
    }

    /// `false`: that upload is gone, finished or replaced, and nothing changed.
    pub fn pause_upload(&self, id: u64, publication_id: Vec<u8>) -> Result<bool> {
        self.0.pause_upload(id, &publication_id)
    }

    /// Also retries a paused upload that had failed.
    pub fn resume_upload(&self, id: u64, publication_id: Vec<u8>) -> Result<bool> {
        self.0.resume_upload(id, &publication_id)
    }

    /// Stops the upload and **deletes the file**, as on the PC: ask the user first.
    pub fn cancel_upload(&self, id: u64, publication_id: Vec<u8>) -> Result<bool> {
        self.0.cancel_upload(id, &publication_id)
    }

    /// `keep` queues recovered data for upload; otherwise it is discarded.
    pub fn resolve_unverified(&self, id: u64, keep: bool) -> Result<()> {
        self.0.resolve_unverified(id, keep)
    }

    /// One upload pass over every job that is due; `cancel` requeues the ones on their way.
    /// `false`: `gate` said no, and nothing was sent.
    pub async fn run_uploads(
        &self,
        gate: Arc<dyn UploadGate>,
        cancel: Arc<Cancellation>,
    ) -> Result<bool> {
        self.0.run_uploads(gate, &cancel.0).await
    }

    /// For when the service stops, after cancelling its passes. Returns how many files have
    /// edits only in memory: while not zero, keep the process alive and go on sending.
    pub async fn stop_uploads(&self) -> Result<u64> {
        self.0.stop_uploads().await
    }

    /// How many files have edits only in memory; a query that stops nothing.
    pub fn ram_only_uploads(&self) -> Result<u64> {
        self.0.ram_only_uploads()
    }

    /// When to run the next pass, in unix milliseconds; `None` if nothing is waiting.
    pub fn next_upload_due(&self) -> Result<Option<i64>> {
        self.0.next_upload_due()
    }

    pub fn pause_all_uploads(&self) -> Result<u64> {
        self.0.pause_all_uploads()
    }

    /// Resumes every paused upload; returns how many there were.
    pub fn resume_all_uploads(&self) -> Result<u64> {
        self.0.resume_all_uploads()
    }

    pub fn retry_failed_uploads(&self) -> Result<u64> {
        self.0.retry_failed_uploads()
    }
}

trait FileOps: Send + Sync {
    fn stat(&self) -> Result<Node>;
    fn read_at<'a>(
        &'a self,
        offset: u64,
        len: u32,
        cancel: &'a runtime::Cancellation,
    ) -> Pending<'a, Vec<u8>>;
    fn write_at<'a>(
        &'a self,
        offset: u64,
        data: Vec<u8>,
        cancel: &'a runtime::Cancellation,
    ) -> Pending<'a, ()>;
    fn truncate<'a>(&'a self, len: u64, cancel: &'a runtime::Cancellation) -> Pending<'a, ()>;
    fn sync_local(&self) -> Result<()>;
    fn close(&self) -> Result<()>;
}

impl<S: RemoteStorage> FileOps for facade::OpenFile<S> {
    fn stat(&self) -> Result<Node> {
        Ok(self.stat()?.into())
    }

    fn read_at<'a>(
        &'a self,
        offset: u64,
        len: u32,
        cancel: &'a runtime::Cancellation,
    ) -> Pending<'a, Vec<u8>> {
        Box::pin(async move { Ok(self.read_at(offset, len, cancel).await?) })
    }

    fn write_at<'a>(
        &'a self,
        offset: u64,
        data: Vec<u8>,
        cancel: &'a runtime::Cancellation,
    ) -> Pending<'a, ()> {
        Box::pin(async move { Ok(self.write_at(offset, data, cancel).await?) })
    }

    fn truncate<'a>(&'a self, len: u64, cancel: &'a runtime::Cancellation) -> Pending<'a, ()> {
        Box::pin(async move { Ok(self.truncate(len, cancel).await?) })
    }

    fn sync_local(&self) -> Result<()> {
        Ok(self.sync_local()?)
    }

    fn close(&self) -> Result<()> {
        Ok(self.close()?)
    }
}

/// An open file. Call [`OpenFile::close_file`] when its content is complete: releasing the Kotlin
/// object after writing without it holds the file as `unverified`.
#[derive(uniffi::Object)]
pub struct OpenFile(Box<dyn FileOps>);

impl OpenFile {
    fn wrap<S: RemoteStorage>(file: facade::OpenFile<S>) -> Arc<Self> {
        Arc::new(Self(Box::new(file)))
    }
}

#[uniffi::export]
impl OpenFile {
    /// The file as it is now, including bytes written and not yet uploaded.
    pub fn stat(&self) -> Result<Node> {
        self.0.stat()
    }

    /// Shorter at the end of the file, empty past it; more than 1 MiB is refused.
    pub async fn read_at(
        &self,
        offset: u64,
        len: u32,
        cancel: Arc<Cancellation>,
    ) -> Result<Vec<u8>> {
        self.0.read_at(offset, len, &cancel.0).await
    }

    /// A write cancelled after part of it was taken leaves the file unverified.
    pub async fn write_at(
        &self,
        offset: u64,
        data: Vec<u8>,
        cancel: Arc<Cancellation>,
    ) -> Result<()> {
        self.0.write_at(offset, data, &cancel.0).await
    }

    pub async fn truncate(&self, len: u64, cancel: Arc<Cancellation>) -> Result<()> {
        self.0.truncate(len, &cancel.0).await
    }

    /// Make what was written durable on the device and queue it for upload.
    pub fn sync_local(&self) -> Result<()> {
        self.0.sync_local()
    }

    /// Not `close`: the Kotlin object already has a `close` that only releases it. Calling this
    /// twice is not an error, and it reports a failure that releasing would swallow.
    pub fn close_file(&self) -> Result<()> {
        self.0.close()
    }
}

/// Where the sign-in stands. The 2FA `hint` is text the user wrote about their password: show it,
/// never log it. `Debug`, and with it Kotlin's `toString`, leaves it out; the field itself does not.
#[derive(Clone, PartialEq, Eq, uniffi::Enum)]
#[uniffi::export(Debug)]
pub enum LoginState {
    LoggedOut,
    /// Show [`Login::qr_url`] as a QR code until `expires_at` (unix seconds).
    QrPending {
        expires_at: i64,
    },
    CodeSent,
    PasswordRequired {
        hint: Option<String>,
    },
    LoggedIn,
}

impl std::fmt::Debug for LoginState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::LoggedOut => f.write_str("LoggedOut"),
            Self::QrPending { expires_at } => {
                write!(f, "QrPending {{ expires_at: {expires_at} }}")
            }
            Self::CodeSent => f.write_str("CodeSent"),
            Self::PasswordRequired { .. } => f.write_str("PasswordRequired { hint: <redacted> }"),
            Self::LoggedIn => f.write_str("LoggedIn"),
        }
    }
}

impl From<AuthState> for LoginState {
    fn from(state: AuthState) -> Self {
        match state {
            AuthState::LoggedOut => Self::LoggedOut,
            AuthState::QrPending { expires, .. } => Self::QrPending {
                expires_at: expires,
            },
            AuthState::CodeSent => Self::CodeSent,
            AuthState::PasswordRequired { hint } => Self::PasswordRequired { hint },
            AuthState::LoggedIn => Self::LoggedIn,
        }
    }
}

trait LoginOps: Send + Sync {
    fn state(&self) -> AuthState;
    fn check<'a>(&'a self, cancel: &'a runtime::Cancellation) -> Pending<'a, LoginState>;
    fn request_code<'a>(
        &'a self,
        phone: String,
        cancel: &'a runtime::Cancellation,
    ) -> Pending<'a, CodeDelivery>;
    fn resend_code<'a>(&'a self, cancel: &'a runtime::Cancellation) -> Pending<'a, CodeDelivery>;
    fn account<'a>(&'a self, cancel: &'a runtime::Cancellation) -> Pending<'a, AccountInfo>;
    fn submit_code<'a>(
        &'a self,
        code: String,
        cancel: &'a runtime::Cancellation,
    ) -> Pending<'a, LoginState>;
    fn submit_password<'a>(
        &'a self,
        password: String,
        cancel: &'a runtime::Cancellation,
    ) -> Pending<'a, ()>;
    fn run_qr<'a>(&'a self, cancel: &'a runtime::Cancellation) -> Pending<'a, ()>;
    fn log_out<'a>(&'a self, cancel: &'a runtime::Cancellation) -> Pending<'a, ()>;
}

impl<T: Transport> LoginOps for login::Login<T> {
    fn state(&self) -> AuthState {
        self.state()
    }

    fn check<'a>(&'a self, cancel: &'a runtime::Cancellation) -> Pending<'a, LoginState> {
        Box::pin(async move { Ok(self.check(cancel).await?.into()) })
    }

    fn request_code<'a>(
        &'a self,
        phone: String,
        cancel: &'a runtime::Cancellation,
    ) -> Pending<'a, CodeDelivery> {
        Box::pin(async move { Ok(self.request_code(phone, cancel).await?) })
    }

    fn account<'a>(&'a self, cancel: &'a runtime::Cancellation) -> Pending<'a, AccountInfo> {
        Box::pin(async move { Ok(self.account(cancel).await?) })
    }

    fn resend_code<'a>(&'a self, cancel: &'a runtime::Cancellation) -> Pending<'a, CodeDelivery> {
        Box::pin(async move { Ok(self.resend_code(cancel).await?) })
    }

    fn submit_code<'a>(
        &'a self,
        code: String,
        cancel: &'a runtime::Cancellation,
    ) -> Pending<'a, LoginState> {
        Box::pin(async move { Ok(self.submit_code(code, cancel).await?.into()) })
    }

    fn submit_password<'a>(
        &'a self,
        password: String,
        cancel: &'a runtime::Cancellation,
    ) -> Pending<'a, ()> {
        Box::pin(async move { Ok(self.submit_password(password, cancel).await?) })
    }

    fn run_qr<'a>(&'a self, cancel: &'a runtime::Cancellation) -> Pending<'a, ()> {
        Box::pin(async move { Ok(self.run_qr(cancel).await?) })
    }

    fn log_out<'a>(&'a self, cancel: &'a runtime::Cancellation) -> Pending<'a, ()> {
        Box::pin(async move { Ok(self.log_out(cancel).await?) })
    }
}

/// The sign-in. Kotlin gets it from `AndroidBackend::login`, over the real Telegram client, with
/// the session kept in the app's [`AndroidSecretStore`].
#[derive(uniffi::Object)]
pub struct Login(Box<dyn LoginOps>);

impl Login {
    pub fn wrap<T: Transport>(login: login::Login<T>) -> Arc<Self> {
        Arc::new(Self(Box::new(login)))
    }
}

#[uniffi::export]
impl Login {
    pub fn state(&self) -> LoginState {
        self.0.state().into()
    }

    /// The link to draw while the state is `QrPending`. It signs a device in: never log it.
    pub fn qr_url(&self) -> Option<String> {
        match self.0.state() {
            AuthState::QrPending { url, .. } => Some(url),
            _ => None,
        }
    }

    /// Whether the stored session still signs in.
    pub async fn check(&self, cancel: Arc<Cancellation>) -> Result<LoginState> {
        self.0.check(&cancel.0).await
    }

    pub async fn request_code(
        &self,
        phone: String,
        cancel: Arc<Cancellation>,
    ) -> Result<CodeDelivery> {
        self.0.request_code(phone, &cancel.0).await
    }

    /// The signed-in account's name and phone.
    pub async fn account(&self, cancel: Arc<Cancellation>) -> Result<AccountInfo> {
        self.0.account(&cancel.0).await
    }

    /// Send the pending code again, the next way Telegram offers. Returns where it went.
    pub async fn resend_code(&self, cancel: Arc<Cancellation>) -> Result<CodeDelivery> {
        self.0.resend_code(&cancel.0).await
    }

    pub async fn submit_code(&self, code: String, cancel: Arc<Cancellation>) -> Result<LoginState> {
        self.0.submit_code(code, &cancel.0).await
    }

    pub async fn submit_password(&self, password: String, cancel: Arc<Cancellation>) -> Result<()> {
        self.0.submit_password(password, &cancel.0).await
    }

    /// Sign out of Telegram and forget the stored session.
    pub async fn log_out(&self, cancel: Arc<Cancellation>) -> Result<()> {
        self.0.log_out(&cancel.0).await
    }

    /// Returns when the code was scanned: signed in, or the state asks for the 2FA password.
    /// Poll [`Login::state`] meanwhile. Any other step stops it, with `cancelled`.
    pub async fn run_qr(&self, cancel: Arc<Cancellation>) -> Result<()> {
        self.0.run_qr(&cancel.0).await
    }
}

/// An app-owned secure store. Session bytes and API credentials cross this callback but never
/// go to logs or a path managed by the bridge.
#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum StoreError {
    #[error("secure storage operation failed")]
    Failed,
}

#[uniffi::export(with_foreign)]
pub trait AndroidSecretStore: Send + Sync {
    fn get(&self, key: String) -> std::result::Result<Option<Vec<u8>>, StoreError>;
    fn put(&self, key: String, value: Vec<u8>) -> std::result::Result<(), StoreError>;
    fn remove(&self, key: String) -> std::result::Result<(), StoreError>;
}

#[uniffi::export(with_foreign)]
pub trait DriveKeyStore: Send + Sync {
    /// The blob is already password-wrapped; the app stores only this ciphertext.
    fn load(&self, drive_id: String) -> std::result::Result<Option<Vec<u8>>, StoreError>;
    fn save(&self, drive_id: String, blob: Vec<u8>) -> std::result::Result<(), StoreError>;
}

/// What the app keeps of a drive outside the registry's folder: its key, password, offline copies
/// and choices. Called once the drive is going away, before its record does.
#[uniffi::export(with_foreign)]
pub trait DriveLeftovers: Send + Sync {
    fn remove(&self, drive_id: String) -> std::result::Result<(), StoreError>;
}

fn forgetting<'a>(
    id: &'a str,
    leftovers: &'a dyn DriveLeftovers,
) -> impl Fn() -> std::result::Result<(), error::BridgeError> + 'a {
    move || {
        leftovers
            .remove(id.to_owned())
            .map_err(|_| error::ErrorCode::Io.into())
    }
}

struct DriveKeyStoreAdapter {
    drive_id: String,
    store: Arc<dyn DriveKeyStore>,
}

impl KeyStore for DriveKeyStoreAdapter {
    fn load(&self) -> telefs_core::error::Result<Option<Vec<u8>>> {
        self.store
            .load(self.drive_id.clone())
            .map_err(|_| CoreError::Io(std::io::Error::other("wrapped key store failed")))
    }

    fn save(&self, blob: &[u8]) -> telefs_core::error::Result<()> {
        self.store
            .save(self.drive_id.clone(), blob.to_vec())
            .map_err(|_| CoreError::Io(std::io::Error::other("wrapped key store failed")))
    }
}

trait DriveRegistryOps: Send + Sync + recovery::RecoveryOps {
    fn drives(&self) -> Result<Vec<drives::DriveRecord>>;
    fn add(&self, record: drives::DriveRecord) -> Result<()>;
    fn create(&self, name: &str, cancel: &runtime::Cancellation) -> Result<drives::DriveRecord>;
    fn rename(&self, id: &str, name: &str, cancel: &runtime::Cancellation) -> Result<()>;
    fn forget(&self) -> Result<()>;
    fn set_verify_uploads(&self, on: bool);
    fn set_read_cache_limit(&self, bytes: u64) -> Result<()>;
    fn clear_read_cache(&self) -> Result<u64>;
    fn enable_encryption(
        &self,
        id: &str,
        store: &dyn KeyStore,
        password: &str,
        cancel: &runtime::Cancellation,
    ) -> Result<()>;
    fn change_password(
        &self,
        id: &str,
        store: &dyn KeyStore,
        old: &str,
        new: &str,
        cancel: &runtime::Cancellation,
    ) -> Result<()>;
    fn sync(&self, id: &str, cancel: &runtime::Cancellation) -> Result<drives::SyncState>;
    fn shared(&self, id: &str, cancel: &runtime::Cancellation) -> Result<bool>;
    fn remove_from_phone(
        &self,
        id: &str,
        leftovers: &dyn DriveLeftovers,
        cancel: &runtime::Cancellation,
    ) -> Result<()>;
    fn delete_everywhere(
        &self,
        id: &str,
        leftovers: &dyn DriveLeftovers,
        cancel: &runtime::Cancellation,
    ) -> Result<()>;
    fn finish_removals(&self, leftovers: &dyn DriveLeftovers);
    fn discover(&self, cancel: &runtime::Cancellation) -> Result<Vec<drives::FoundDrive>>;
    fn adopt(&self, channel_id: i64, cancel: &runtime::Cancellation)
    -> Result<drives::DriveRecord>;
    fn password_hint(&self, id: &str, cancel: &runtime::Cancellation) -> Result<Option<String>>;
    fn set_password_hint(
        &self,
        id: &str,
        store: &dyn KeyStore,
        password: &str,
        hint: &str,
        cancel: &runtime::Cancellation,
    ) -> Result<()>;
    fn open(
        &self,
        id: &str,
        unlock: Option<(&dyn KeyStore, &str)>,
        cancel: &runtime::Cancellation,
    ) -> Result<Arc<Drive>>;
}

impl<T: Transport> DriveRegistryOps for drives::Registry<T> {
    fn drives(&self) -> Result<Vec<drives::DriveRecord>> {
        Ok(drives::Registry::drives(self)?)
    }

    fn add(&self, record: drives::DriveRecord) -> Result<()> {
        Ok(drives::Registry::add(self, record)?)
    }

    fn create(&self, name: &str, cancel: &runtime::Cancellation) -> Result<drives::DriveRecord> {
        Ok(drives::Registry::create(self, name, cancel)?)
    }

    fn rename(&self, id: &str, name: &str, cancel: &runtime::Cancellation) -> Result<()> {
        Ok(drives::Registry::rename(self, id, name, cancel)?)
    }

    fn forget(&self) -> Result<()> {
        Ok(drives::Registry::forget(self)?)
    }

    fn set_verify_uploads(&self, on: bool) {
        drives::Registry::set_verify_uploads(self, on)
    }

    fn set_read_cache_limit(&self, bytes: u64) -> Result<()> {
        Ok(drives::Registry::set_read_cache_limit(self, bytes)?)
    }

    fn clear_read_cache(&self) -> Result<u64> {
        Ok(drives::Registry::clear_read_cache(self)?)
    }

    fn enable_encryption(
        &self,
        id: &str,
        store: &dyn KeyStore,
        password: &str,
        cancel: &runtime::Cancellation,
    ) -> Result<()> {
        Ok(drives::Registry::enable_encryption(
            self, id, store, password, cancel,
        )?)
    }

    fn change_password(
        &self,
        id: &str,
        store: &dyn KeyStore,
        old: &str,
        new: &str,
        cancel: &runtime::Cancellation,
    ) -> Result<()> {
        Ok(drives::Registry::change_password(
            self, id, store, old, new, cancel,
        )?)
    }

    fn password_hint(&self, id: &str, cancel: &runtime::Cancellation) -> Result<Option<String>> {
        Ok(drives::Registry::password_hint(self, id, cancel)?)
    }

    fn set_password_hint(
        &self,
        id: &str,
        store: &dyn KeyStore,
        password: &str,
        hint: &str,
        cancel: &runtime::Cancellation,
    ) -> Result<()> {
        Ok(drives::Registry::set_password_hint(
            self, id, store, password, hint, cancel,
        )?)
    }

    fn sync(&self, id: &str, cancel: &runtime::Cancellation) -> Result<drives::SyncState> {
        Ok(drives::Registry::sync(self, id, cancel)?)
    }

    fn shared(&self, id: &str, cancel: &runtime::Cancellation) -> Result<bool> {
        Ok(drives::Registry::shared(self, id, cancel)?)
    }

    fn remove_from_phone(
        &self,
        id: &str,
        leftovers: &dyn DriveLeftovers,
        cancel: &runtime::Cancellation,
    ) -> Result<()> {
        let forget = forgetting(id, leftovers);
        Ok(drives::Registry::remove_from_phone(
            self, id, &forget, cancel,
        )?)
    }

    fn delete_everywhere(
        &self,
        id: &str,
        leftovers: &dyn DriveLeftovers,
        cancel: &runtime::Cancellation,
    ) -> Result<()> {
        let forget = forgetting(id, leftovers);
        Ok(drives::Registry::delete_everywhere(
            self, id, &forget, cancel,
        )?)
    }

    fn finish_removals(&self, leftovers: &dyn DriveLeftovers) {
        drives::Registry::finish_removals(self, &|id| forgetting(id, leftovers)())
    }

    fn discover(&self, cancel: &runtime::Cancellation) -> Result<Vec<drives::FoundDrive>> {
        Ok(drives::Registry::discover(self, cancel)?)
    }

    fn adopt(
        &self,
        channel_id: i64,
        cancel: &runtime::Cancellation,
    ) -> Result<drives::DriveRecord> {
        Ok(drives::Registry::adopt(self, channel_id, cancel)?)
    }

    fn open(
        &self,
        id: &str,
        unlock: Option<(&dyn KeyStore, &str)>,
        cancel: &runtime::Cancellation,
    ) -> Result<Arc<Drive>> {
        Ok(Drive::wrap(drives::Registry::open(
            self, id, unlock, cancel,
        )?))
    }
}

/// The phone's drive list and open volumes, backed by one shared Telegram transport.
#[derive(uniffi::Object)]
pub struct DriveRegistry(Box<dyn DriveRegistryOps>);

impl DriveRegistry {
    pub fn wrap<T: Transport>(registry: drives::Registry<T>) -> Arc<Self> {
        Arc::new(Self(Box::new(registry)))
    }
}

#[uniffi::export]
impl DriveRegistry {
    pub fn drives(&self) -> Result<Vec<drives::DriveRecord>> {
        self.0.drives()
    }

    pub fn add(&self, record: drives::DriveRecord) -> Result<()> {
        self.0.add(record)
    }

    /// A new, unencrypted drive, made in the account and added to this phone.
    pub fn create(&self, name: String, cancel: Arc<Cancellation>) -> Result<drives::DriveRecord> {
        self.0.create(&name, &cancel.0)
    }

    /// Rename a drive and its channel; see `Registry::rename`.
    pub fn rename(&self, id: String, name: String, cancel: Arc<Cancellation>) -> Result<()> {
        self.0.rename(&id, &name, &cancel.0)
    }

    /// Forget which drives this phone has; see `Registry::forget`.
    pub fn forget(&self) -> Result<()> {
        self.0.forget()
    }

    /// See `Registry::set_verify_uploads`.
    pub fn set_verify_uploads(&self, on: bool) {
        self.0.set_verify_uploads(on)
    }

    /// See `Registry::set_read_cache_limit`.
    pub fn set_read_cache_limit(&self, bytes: u64) -> Result<()> {
        self.0.set_read_cache_limit(bytes)
    }

    /// See `Registry::clear_read_cache`.
    pub fn clear_read_cache(&self) -> Result<u64> {
        self.0.clear_read_cache()
    }

    /// Give a drive a password; see `Registry::enable_encryption`.
    pub fn enable_encryption(
        &self,
        id: String,
        password: String,
        key_store: Arc<dyn DriveKeyStore>,
        cancel: Arc<Cancellation>,
    ) -> Result<()> {
        let password = Zeroizing::new(password);
        let store = DriveKeyStoreAdapter {
            drive_id: id.clone(),
            store: key_store,
        };
        self.0.enable_encryption(&id, &store, &password, &cancel.0)
    }

    /// See `Registry::password_hint`.
    pub fn password_hint(&self, id: String, cancel: Arc<Cancellation>) -> Result<Option<String>> {
        self.0.password_hint(&id, &cancel.0)
    }

    /// See `Registry::set_password_hint`.
    pub fn set_password_hint(
        &self,
        id: String,
        password: String,
        hint: String,
        key_store: Arc<dyn DriveKeyStore>,
        cancel: Arc<Cancellation>,
    ) -> Result<()> {
        let password = Zeroizing::new(password);
        let store = DriveKeyStoreAdapter {
            drive_id: id.clone(),
            store: key_store,
        };
        self.0
            .set_password_hint(&id, &store, &password, &hint, &cancel.0)
    }

    /// See `Registry::change_password`.
    pub fn change_password(
        &self,
        id: String,
        old: String,
        password: String,
        key_store: Arc<dyn DriveKeyStore>,
        cancel: Arc<Cancellation>,
    ) -> Result<()> {
        let (old, password) = (Zeroizing::new(old), Zeroizing::new(password));
        let store = DriveKeyStoreAdapter {
            drive_id: id.clone(),
            store: key_store,
        };
        self.0
            .change_password(&id, &store, &old, &password, &cancel.0)
    }

    /// Bring an open drive and its channel in step; see `Registry::sync`.
    pub fn sync(&self, id: String, cancel: Arc<Cancellation>) -> Result<drives::SyncState> {
        self.0.sync(&id, &cancel.0)
    }

    /// See `Registry::shared`.
    pub fn shared(&self, id: String, cancel: Arc<Cancellation>) -> Result<bool> {
        self.0.shared(&id, &cancel.0)
    }

    /// See `Registry::remove_from_phone`.
    pub fn remove_from_phone(
        &self,
        id: String,
        leftovers: Arc<dyn DriveLeftovers>,
        cancel: Arc<Cancellation>,
    ) -> Result<()> {
        self.0.remove_from_phone(&id, leftovers.as_ref(), &cancel.0)
    }

    /// See `Registry::delete_everywhere`.
    pub fn delete_everywhere(
        &self,
        id: String,
        leftovers: Arc<dyn DriveLeftovers>,
        cancel: Arc<Cancellation>,
    ) -> Result<()> {
        self.0.delete_everywhere(&id, leftovers.as_ref(), &cancel.0)
    }

    /// See `Registry::finish_removals`.
    pub fn finish_removals(&self, leftovers: Arc<dyn DriveLeftovers>) {
        self.0.finish_removals(leftovers.as_ref())
    }

    /// The drive channels of the signed-in account.
    pub fn discover(&self, cancel: Arc<Cancellation>) -> Result<Vec<drives::FoundDrive>> {
        self.0.discover(&cancel.0)
    }

    /// Add a found drive to this phone's list.
    pub fn adopt(&self, channel_id: i64, cancel: Arc<Cancellation>) -> Result<drives::DriveRecord> {
        self.0.adopt(channel_id, &cancel.0)
    }

    /// Open a drive without encryption. Encrypted drives need `open_encrypted`.
    pub fn open(&self, id: String, cancel: Arc<Cancellation>) -> Result<Arc<Drive>> {
        self.0.open(&id, None, &cancel.0)
    }

    pub fn open_encrypted(
        &self,
        id: String,
        password: String,
        key_store: Arc<dyn DriveKeyStore>,
        cancel: Arc<Cancellation>,
    ) -> Result<Arc<Drive>> {
        let password = Zeroizing::new(password);
        let key_store = DriveKeyStoreAdapter {
            drive_id: id.clone(),
            store: key_store,
        };
        self.0
            .open(&id, Some((&key_store, password.as_str())), &cancel.0)
    }
}

struct SecretStoreAdapter(Arc<dyn AndroidSecretStore>);

impl TelegramSecretStore for SecretStoreAdapter {
    fn get(&self, key: &str) -> std::result::Result<Option<Vec<u8>>, SecretError> {
        self.0
            .get(key.to_owned())
            .map_err(|_| SecretError::Io("Android secure store failed".into()))
    }

    fn put(&self, key: &str, value: &[u8]) -> std::result::Result<(), SecretError> {
        self.0
            .put(key.to_owned(), value.to_vec())
            .map_err(|_| SecretError::Io("Android secure store failed".into()))
    }

    fn remove(&self, key: &str) -> std::result::Result<(), SecretError> {
        self.0
            .remove(key.to_owned())
            .map_err(|_| SecretError::Io("Android secure store failed".into()))
    }
}

/// The real Telegram client and the login/drive objects the app uses over UniFFI.
#[cfg(feature = "grammers")]
#[derive(uniffi::Object)]
pub struct AndroidBackend {
    login: Arc<Login>,
    drives: Arc<DriveRegistry>,
    pub(crate) transport: Arc<GrammersTransport>,
    pub(crate) secrets: Arc<dyn TelegramSecretStore>,
}

#[cfg(feature = "grammers")]
#[uniffi::export]
impl AndroidBackend {
    /// Create the real transport without connecting. Stored session bytes stay in the app's
    /// secure store; the first network request is a login check or drive operation.
    #[uniffi::constructor]
    pub fn new(
        data_dir: String,
        device: drives::Device,
        app_store: Arc<dyn AndroidSecretStore>,
    ) -> Result<Arc<Self>> {
        let secrets: Arc<dyn TelegramSecretStore> = Arc::new(SecretStoreAdapter(app_store));
        let credentials = ApiCreds::resolve(secrets.as_ref())
            .map_err(error::BridgeError::from)?
            .ok_or_else(|| error::BridgeError::from(error::ErrorCode::KeyUnavailable))?;
        let session = MemSession::load(secrets.as_ref()).map_err(error::BridgeError::from)?;
        let api_id = credentials.api_id;
        let transport_secrets = secrets.clone();
        let transport = runtime::wait(async move {
            Arc::new(GrammersTransport::start(
                api_id,
                Arc::new(session),
                transport_secrets,
            ))
        });
        let clock: telefs_telegram::auth::Clock = Arc::new(|| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs()
                .min(i64::MAX as u64) as i64
        });
        let login = Login::wrap(login::Login::new(
            transport.clone(),
            credentials,
            secrets.clone(),
            clock,
        ));
        let drives =
            DriveRegistry::wrap(drives::Registry::new(data_dir, transport.clone(), device));
        Ok(Arc::new(Self {
            login,
            drives,
            transport,
            secrets,
        }))
    }

    pub fn login(&self) -> Arc<Login> {
        self.login.clone()
    }

    pub fn drives(&self) -> Arc<DriveRegistry> {
        self.drives.clone()
    }
}
