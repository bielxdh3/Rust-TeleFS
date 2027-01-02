//! The MTProto calls TeleFS uses, as a small trait. `grammers_impl` implements it for real;
//! `testing::FakeTransport` implements it in memory.

use crate::error::TgError;
use serde::{Deserialize, Serialize};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

pub type TgResult<T> = Result<T, TgError>;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UploadTransportStats {
    /// Chunk bytes the remote confirmed since this transport started.
    pub confirmed_bytes: u64,
    /// Upload chunk RPCs currently awaiting a result.
    pub chunks_in_flight: usize,
    /// Upload connections with at least one RPC in flight.
    pub busy_connections: usize,
    /// Connections available to the upload pool.
    pub total_connections: usize,
    /// Median response time of recent chunk RPCs.
    pub median_chunk_rtt: Duration,
    /// 95th percentile response time of recent chunk RPCs.
    pub p95_chunk_rtt: Duration,
    /// Flood wait episodes observed since the transport started.
    pub flood_waits: u64,
    /// Remaining time of a shared flood pause, if one is active.
    pub flood_wait_remaining: Duration,
    /// Cumulative time spent waiting for chunk request capacity.
    pub chunk_permit_wait_total: Duration,
    /// Cumulative number of chunk request capacity waits.
    pub chunk_permit_wait_count: u64,
    /// Largest wait since the previous stats snapshot.
    pub chunk_permit_wait_max: Duration,
    /// Upload chunks currently in flight on each connection.
    pub per_connection_chunks_in_flight: [usize; crate::lanes::MAX_UPLOAD_CONNECTIONS],
    /// Upload copies sent again because a chunk answer was lost or delayed.
    pub resent_copies: u64,
}

/// Where Telegram sends a login code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeVia {
    /// A message in a Telegram app already signed in.
    App,
    Sms,
    Call,
    /// The code went to the account's login e-mail.
    Email,
    /// Telegram wants a login e-mail before it sends the code.
    EmailSetup,
    /// A verification code went to the e-mail being set up.
    EmailSetupSent,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CodeInfo {
    pub via: CodeVia,
    /// What sending it again would use; `None` when it cannot be sent again.
    pub next: Option<CodeVia>,
    /// Seconds after sending before it may be sent again.
    pub wait_secs: u32,
}

/// Result of `auth.exportLoginToken` / `auth.importLoginToken`. `Debug` hides the tokens.
#[derive(Clone, PartialEq, Eq)]
pub enum LoginToken {
    /// Show `tg://login?token=<base64url(token)>` as a QR code until `expires` (unix seconds).
    Token { token: Vec<u8>, expires: i64 },
    /// The account lives on another data center: import the token there.
    MigrateTo { dc: i32, token: Vec<u8> },
    /// Logged in; `dc` is the account's home data center when known.
    Success { dc: Option<i32> },
}

impl std::fmt::Debug for LoginToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Token { token, expires } => {
                write!(
                    f,
                    "Token {{ token: <{} bytes redacted>, expires: {expires} }}",
                    token.len()
                )
            }
            Self::MigrateTo { dc, token } => {
                write!(
                    f,
                    "MigrateTo {{ dc: {dc}, token: <{} bytes redacted> }}",
                    token.len()
                )
            }
            Self::Success { dc } => write!(f, "Success {{ dc: {dc:?} }}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignIn {
    Done,
    PasswordRequired { hint: Option<String> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ChannelRef {
    pub id: i64,
    pub access_hash: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelRoute {
    pub dialog_id: i64,
    pub channel: ChannelRef,
    /// Stable catalog identity of the mapped top-level directory. Missing on older routing data.
    #[serde(default)]
    pub node_id: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelInfo {
    pub channel: ChannelRef,
    pub title: String,
    pub about: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogKind {
    SavedMessages,
    Group,
    Channel,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DialogInfo {
    /// Opaque account-local ID accepted by `list_documents`.
    pub id: i64,
    pub title: String,
    pub kind: DialogKind,
    /// Present only when the selected dialog can be used as a writable broadcast channel.
    pub channel: Option<ChannelRef>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatDocument {
    pub message_id: i32,
    pub name: String,
    pub size: u64,
    pub mime_type: Option<String>,
    /// True for TeleFS' own part, snapshot, and control documents.
    pub telefs_owned: bool,
}

/// What a chat's file listing found. `truncated` means older files may exist that were not
/// reached (the limit was hit or Telegram kept asking to wait).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ChatListing {
    pub documents: Vec<ChatDocument>,
    pub truncated: bool,
}

/// Which documents of a chat a listing is after.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Wanted {
    pub photos: bool,
    pub videos: bool,
    pub other: bool,
    /// Unix seconds; older messages are not wanted. 0 is the whole history.
    pub since: i64,
}

impl Default for Wanted {
    fn default() -> Self {
        Self {
            photos: true,
            videos: true,
            other: true,
            since: 0,
        }
    }
}

impl Wanted {
    pub fn keeps(&self, name: &str, mime_type: Option<&str>) -> bool {
        match document_category(name, mime_type) {
            "Photos" => self.photos,
            "Videos" => self.videos,
            _ => self.other,
        }
    }
}

/// The folder a chat's document is shown in.
pub fn document_category(name: &str, mime_type: Option<&str>) -> &'static str {
    let leaf = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let extension = leaf
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase())
        .unwrap_or_default();
    let mime = mime_type.unwrap_or_default().to_ascii_lowercase();
    let has_extension = |extensions: &[&str]| extensions.contains(&extension.as_str());

    if has_extension(&[
        "exe", "msi", "dll", "sys", "bat", "cmd", "ps1", "sh", "appx", "msix", "apk", "deb", "rpm",
        "dmg", "pkg",
    ]) || matches!(
        mime.as_str(),
        "application/x-msdownload" | "application/vnd.microsoft.portable-executable"
    ) {
        "Programs"
    } else if has_extension(&[
        "zip", "rar", "7z", "tar", "gz", "tgz", "bz2", "xz", "zst", "cab", "iso",
    ]) || matches!(
        mime.as_str(),
        "application/zip" | "application/x-7z-compressed" | "application/x-rar-compressed"
    ) {
        "Archives"
    } else if mime.starts_with("image/")
        || has_extension(&[
            "png", "jpg", "jpeg", "gif", "bmp", "webp", "tif", "tiff", "heic", "heif", "avif",
        ])
    {
        "Photos"
    } else if mime.starts_with("video/")
        || has_extension(&[
            "mp4", "m4v", "mov", "avi", "mkv", "webm", "wmv", "mpeg", "mpg", "3gp",
        ])
    {
        "Videos"
    } else if mime.starts_with("audio/")
        || has_extension(&[
            "mp3", "wav", "flac", "aac", "m4a", "ogg", "opus", "wma", "alac",
        ])
    {
        "Music"
    } else if matches!(
        extension.as_str(),
        "pdf"
            | "txt"
            | "md"
            | "rtf"
            | "csv"
            | "tsv"
            | "doc"
            | "docx"
            | "xls"
            | "xlsx"
            | "ppt"
            | "pptx"
            | "odt"
            | "ods"
            | "odp"
            | "epub"
    ) || mime.starts_with("text/")
        || mime.starts_with("application/vnd.openxmlformats-officedocument.")
        || matches!(mime.as_str(), "application/pdf" | "application/msword")
    {
        "Documents"
    } else {
        "Other"
    }
}

/// Everything needed to download a document. `Debug` hides the access hash and file reference.
#[derive(Clone, PartialEq, Eq)]
pub struct DocRef {
    pub id: i64,
    pub access_hash: i64,
    pub file_reference: Vec<u8>,
    pub dc: i32,
    pub size: u64,
    /// Set for an ordinary (compressed) photo: the size type to download. `None`: a document.
    pub photo_size: Option<String>,
}

impl std::fmt::Debug for DocRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DocRef")
            .field("id", &self.id)
            .field("access_hash", &"<redacted>")
            .field("file_reference", &"<redacted>")
            .field("dc", &self.dc)
            .field("size", &self.size)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub id: i32,
    pub text: String,
    pub doc: Option<DocRef>,
}

#[derive(Debug, Clone, Copy)]
pub struct DocumentUpload<'a> {
    pub channel: ChannelRef,
    pub file_id: i64,
    /// Stable idempotency key for retries of this publication.
    pub random_id: i64,
    pub total_parts: u32,
    /// `inputFileBig` (file above 10 MiB) instead of `inputFile`.
    pub big: bool,
    pub name: &'a str,
    pub caption: &'a str,
}

pub trait Transport: Send + Sync + 'static {
    /// Serialized session (auth keys) to be stored by the caller, if this transport has one.
    fn session_bytes(&self) -> Option<Vec<u8>> {
        None
    }

    /// A shared budget for chunk RPCs across parts and storage instances.
    fn upload_slots(&self) -> Arc<tokio::sync::Semaphore> {
        Arc::new(tokio::sync::Semaphore::new(
            crate::lanes::MAX_UPLOAD_CHUNKS_IN_FLIGHT,
        ))
    }

    /// Shared adaptive chunk gate. Implementations with a controller should return its window so
    /// every storage instance observes the same growth and backoff decisions.
    fn adaptive_upload_window(&self) -> Arc<crate::lanes::UploadWindow> {
        Arc::new(crate::lanes::UploadWindow::new(
            crate::lanes::MAX_UPLOAD_CHUNKS_IN_FLIGHT,
        ))
    }

    /// The account has just signed in: a session that a sign-out wiped may be stored again.
    fn signed_in(&self) {}

    /// A call on the main connection got no answer in time. Implementations may use this to
    /// rebuild that connection when it keeps stalling.
    fn main_call_stalled(&self) {}

    /// Snapshot upload connection and timing counters. Byte and wait counters are cumulative.
    /// Count a flood wait met outside the upload chunks in [`UploadTransportStats`].
    fn note_flood_wait(&self, _wait: Duration) {}

    fn upload_stats(&self) -> UploadTransportStats {
        UploadTransportStats::default()
    }

    /// Time left of a shared flood pause. Unlike [`Self::upload_stats`], reading it resets nothing.
    fn flood_wait_remaining(&self) -> Duration {
        Duration::ZERO
    }

    /// Record time spent waiting for a storage-level upload chunk slot.
    fn record_chunk_permit_wait(&self, _wait: Duration) {}

    // ----- authorization -----
    fn is_authorized(&self) -> impl Future<Output = TgResult<bool>> + Send;
    fn export_login_token(
        &self,
        api_id: i32,
        api_hash: &str,
    ) -> impl Future<Output = TgResult<LoginToken>> + Send;
    fn import_login_token(
        &self,
        dc: i32,
        token: Vec<u8>,
    ) -> impl Future<Output = TgResult<LoginToken>> + Send;
    /// Resolves when the server pushed `updateLoginToken` (the QR was scanned).
    fn login_token_update(&self) -> impl Future<Output = ()> + Send;
    /// `auth.sendCode`; the transport remembers the pending code.
    fn request_code(
        &self,
        phone: &str,
        api_hash: &str,
    ) -> impl Future<Output = TgResult<()>> + Send;
    fn sign_in(&self, code: &str) -> impl Future<Output = TgResult<SignIn>> + Send;
    /// How the pending code was sent; `None` without a pending code.
    fn code_info(&self) -> impl Future<Output = Option<CodeInfo>> + Send {
        async { None }
    }
    /// `auth.resendCode`: send the pending code again, the way [`CodeInfo::next`] names.
    fn resend_code(&self) -> impl Future<Output = TgResult<()>> + Send {
        async { Err(TgError::Other("the code cannot be sent again".into())) }
    }
    /// `account.sendVerifyEmailCode` while [`CodeVia::EmailSetup`] is pending.
    fn send_login_email(&self, _email: &str) -> impl Future<Output = TgResult<()>> + Send {
        async { Err(TgError::Other("no login e-mail is being asked".into())) }
    }
    /// `account.verifyEmail`; Telegram then sends the login code.
    fn confirm_login_email(&self, _code: &str) -> impl Future<Output = TgResult<()>> + Send {
        async { Err(TgError::Other("no login e-mail is being asked".into())) }
    }
    /// SRP check (`auth.checkPassword`).
    fn check_password(&self, password: &str) -> impl Future<Output = TgResult<()>> + Send;
    fn log_out(&self) -> impl Future<Output = TgResult<()>> + Send;
    fn is_premium(&self) -> impl Future<Output = TgResult<bool>> + Send;
    /// The signed-in account's name and phone (digits), for the settings screen.
    fn account(&self) -> impl Future<Output = TgResult<(String, String)>> + Send {
        async { Err(TgError::Other("the account cannot be read".into())) }
    }

    // ----- channels -----
    fn create_channel(
        &self,
        title: &str,
        about: &str,
    ) -> impl Future<Output = TgResult<ChannelInfo>> + Send;
    /// Broadcast channels the user created, with their `about`. Never scans other chats.
    fn owned_channels(&self) -> impl Future<Output = TgResult<Vec<ChannelInfo>>> + Send;
    /// Dialogs the user explicitly asks to inspect, bounded by the implementation.
    fn list_dialogs(&self) -> impl Future<Output = TgResult<Vec<DialogInfo>>> + Send;
    /// Documents in one explicitly selected dialog. This call is read-only.
    fn list_documents(
        &self,
        dialog: i64,
        limit: usize,
    ) -> impl Future<Output = TgResult<ChatListing>> + Send;
    /// The documents of `dialog` newer than message `after`, without walking the older history.
    fn list_new_documents(
        &self,
        dialog: i64,
        after: i32,
    ) -> impl Future<Output = TgResult<ChatListing>> + Send {
        async move {
            let mut listing = self.list_documents(dialog, usize::MAX).await?;
            listing.documents.retain(|d| d.message_id > after);
            Ok(listing)
        }
    }
    /// The `wanted` documents of `dialog`: all newer than message `after`, or with `after` 0
    /// the newest `limit`. The default cannot tell dates apart: real transports override it.
    fn list_wanted_documents(
        &self,
        dialog: i64,
        after: i32,
        limit: usize,
        wanted: Wanted,
    ) -> impl Future<Output = TgResult<ChatListing>> + Send {
        async move {
            let mut listing = if after == 0 {
                self.list_documents(dialog, limit).await?
            } else {
                self.list_new_documents(dialog, after).await?
            };
            listing
                .documents
                .retain(|d| wanted.keeps(&d.name, d.mime_type.as_deref()));
            Ok(listing)
        }
    }
    /// Refresh document metadata in any explicitly selected dialog. The default supports
    /// broadcast channels for transports that only implement the older channel lookup.
    fn get_dialog_message(
        &self,
        dialog: i64,
        id: i32,
    ) -> impl Future<Output = TgResult<Option<Message>>> + Send {
        async move {
            let channel = self
                .list_dialogs()
                .await?
                .into_iter()
                .find(|item| item.id == dialog)
                .and_then(|item| item.channel)
                .ok_or_else(|| TgError::Other("selected dialog cannot be read".into()))?;
            self.get_message(channel, id).await
        }
    }
    /// Delete a channel created by this request when its local registration cannot be committed.
    fn delete_channel(&self, channel: ChannelRef) -> impl Future<Output = TgResult<()>> + Send;
    fn set_about(
        &self,
        channel: ChannelRef,
        about: &str,
    ) -> impl Future<Output = TgResult<()>> + Send;
    /// Rename an existing writable channel selected for a mapped drive folder.
    /// A title the channel already has counts as renamed.
    fn set_title(
        &self,
        channel: ChannelRef,
        title: &str,
    ) -> impl Future<Output = TgResult<()>> + Send {
        let edit = self.edit_title(channel, title);
        async move {
            match edit.await {
                Err(e) if e.name() == Some("CHAT_NOT_MODIFIED") => Ok(()),
                done => done,
            }
        }
    }
    /// The raw title request behind `set_title`: Telegram refuses an unchanged title.
    fn edit_title(
        &self,
        _channel: ChannelRef,
        _title: &str,
    ) -> impl Future<Output = TgResult<()>> + Send {
        async {
            Err(TgError::Other(
                "channel title changes are not supported".into(),
            ))
        }
    }

    // ----- messages and files -----
    fn save_file_part(
        &self,
        file_id: i64,
        part: u32,
        total_parts: u32,
        big: bool,
        bytes: Vec<u8>,
    ) -> impl Future<Output = TgResult<()>> + Send;
    /// Shared-buffer form used by TelegramStorage so retries do not clone the chunk payload.
    /// The default keeps existing transports source-compatible; production transports override
    /// it to clone only at the MTProto serialization boundary.
    fn save_file_part_shared(
        &self,
        file_id: i64,
        part: u32,
        total_parts: u32,
        big: bool,
        bytes: Arc<Vec<u8>>,
    ) -> impl Future<Output = TgResult<()>> + Send {
        self.save_file_part(file_id, part, total_parts, big, bytes.as_ref().clone())
    }
    fn send_document(
        &self,
        upload: DocumentUpload<'_>,
    ) -> impl Future<Output = TgResult<Message>> + Send;
    fn send_text(
        &self,
        channel: ChannelRef,
        text: &str,
    ) -> impl Future<Output = TgResult<Message>> + Send;
    fn get_message(
        &self,
        channel: ChannelRef,
        id: i32,
    ) -> impl Future<Output = TgResult<Option<Message>>> + Send;
    /// The messages of `ids` (at most 100) that still exist, in one request where the transport
    /// can.
    fn get_messages(
        &self,
        channel: ChannelRef,
        ids: &[i32],
    ) -> impl Future<Output = TgResult<Vec<Message>>> + Send {
        async move {
            let mut found = Vec::new();
            for &id in ids {
                found.extend(self.get_message(channel, id).await?);
            }
            Ok(found)
        }
    }
    /// Every document whose caption contains the exact stable publication marker. A marker
    /// word is not proof of identity: the caller checks the whole caption before using one.
    fn find_document_by_marker(
        &self,
        channel: ChannelRef,
        marker: &str,
    ) -> impl Future<Output = TgResult<Vec<Message>>> + Send;
    /// Forward a document message into another channel. `None` when unsupported.
    fn forward_document(
        &self,
        _from: ChannelRef,
        _message: i32,
        _to: ChannelRef,
        _random_id: i64,
    ) -> impl Future<Output = TgResult<Option<i32>>> + Send {
        async { Ok(None) }
    }
    /// The dialog ID of a channel the account is in.
    fn dialog_id(&self, channel: ChannelRef) -> i64 {
        channel.id
    }
    /// Every message of the channel after message `after`, oldest first. It reads the history,
    /// not the search index, which can show a later message before an earlier one.
    fn history_after(
        &self,
        channel: ChannelRef,
        after: i32,
    ) -> impl Future<Output = TgResult<Vec<Message>>> + Send;
    fn delete_messages(
        &self,
        channel: ChannelRef,
        ids: &[i32],
    ) -> impl Future<Output = TgResult<()>> + Send;
    fn pin_message(
        &self,
        channel: ChannelRef,
        id: i32,
    ) -> impl Future<Output = TgResult<()>> + Send;
    /// The channel's pinned messages, newest first (a bounded page; other pins may exist).
    fn pinned_messages(
        &self,
        channel: ChannelRef,
    ) -> impl Future<Output = TgResult<Vec<Message>>> + Send;
    /// Copy the account's authorization from the home data center to `dc`, so requests there are
    /// accepted (`auth.exportAuthorization` then `auth.importAuthorization`).
    fn import_authorization(&self, dc: i32) -> impl Future<Output = TgResult<()>> + Send;
    /// `upload.getFile`, non-precise, on `dc` (or the document's own data center when `None`).
    fn get_file(
        &self,
        doc: &DocRef,
        dc: Option<i32>,
        offset: u64,
        limit: u32,
    ) -> impl Future<Output = TgResult<Vec<u8>>> + Send;
    /// Fetch one aligned cell and copy the requested `skip..skip + output.len()` range directly
    /// into `output`. Implementations may override this to avoid returning a per-cell `Vec`.
    fn get_file_into(
        &self,
        doc: &DocRef,
        dc: Option<i32>,
        offset: u64,
        limit: u32,
        skip: usize,
        output: &mut [u8],
    ) -> impl Future<Output = TgResult<usize>> + Send {
        async move {
            let bytes = self.get_file(doc, dc, offset, limit).await?;
            let start = skip.min(bytes.len());
            let copied = output.len().min(bytes.len() - start);
            output[..copied].copy_from_slice(&bytes[start..start + copied]);
            Ok(copied)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ChannelRoute;

    #[test]
    fn folder_routes_without_node_ids_remain_readable() {
        let old = r#"{"dialog_id":123,"channel":{"id":-100123,"access_hash":456}}"#;
        let route: ChannelRoute = serde_json::from_str(old).unwrap();
        assert_eq!(route.dialog_id, 123);
        assert_eq!(route.node_id, None);
    }
}
