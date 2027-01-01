//! The real MTProto [`Transport`], over grammers 0.12 (pinned). Never run by the test suite
//! without an explicit opt-in (see `tests/live_smoke.rs`).

use crate::error::TgError;
use crate::proxy::{ProxyError, ProxySettings, Relay};
use crate::secrets::{KEY_SESSION, SecretError, SecretStore};
use crate::transport::*;
use grammers_client::client::PasswordToken;
use grammers_client::{Client, SignInError};
use grammers_mtsender::{ConnectionParams, InvocationError, SenderPool, SenderPoolFatHandle};
use grammers_session::types::{
    ChannelState, DcOption, PeerId, PeerInfo, PeerRef, UpdateState, UpdatesState,
};
use grammers_session::updates::UpdatesLike;
use grammers_session::{BoxFuture, Session, SessionData};
use grammers_tl_types as tl;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::convert::Infallible;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::sync::Notify;

const MAX_TRACKED_UPLOAD_CHUNKS: usize = 64 * 1024;

type ChunkAttempt = Result<(usize, bool, bool), (usize, TgError, bool)>;

fn upload_error_to_return(
    rebuild_error: Option<TgError>,
    terminal: Option<TgError>,
    flood: Option<(usize, TgError)>,
) -> Option<TgError> {
    rebuild_error
        .or(terminal)
        .or_else(|| flood.and_then(|(lane, error)| (lane == 0).then_some(error)))
}

#[derive(Clone, Copy)]
struct UploadChunk {
    file_id: i64,
    part: u32,
    total_parts: u32,
    big: bool,
}

#[derive(Default)]
struct UploadResendState {
    seen: HashSet<(i64, u32)>,
    confirmed: HashSet<(i64, u32)>,
    order: VecDeque<(i64, u32)>,
}

#[derive(Default)]
struct UploadResendTracker {
    state: Mutex<UploadResendState>,
}

impl UploadResendTracker {
    /// Return true when this file chunk has already been sent at least once.
    fn note_attempt(&self, file_id: i64, part: u32) -> bool {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let key = (file_id, part);
        if !state.seen.insert(key) {
            return true;
        }
        state.order.push_back(key);
        if state.order.len() > MAX_TRACKED_UPLOAD_CHUNKS
            && let Some(expired) = state.order.pop_front()
        {
            state.seen.remove(&expired);
            state.confirmed.remove(&expired);
        }
        false
    }

    /// Return true only for the first server confirmation of this chunk.
    fn note_success(&self, file_id: i64, part: u32) -> bool {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .confirmed
            .insert((file_id, part))
    }

    fn clear_file(&self, file_id: i64) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.seen.retain(|(id, _)| *id != file_id);
        state.confirmed.retain(|(id, _)| *id != file_id);
        state.order.retain(|(id, _)| *id != file_id);
    }
}

// ---------------------------------------------------------------------------------------------
// Session storage we control: grammers never touches a file; bytes go through a SecretStore.
// ---------------------------------------------------------------------------------------------

/// Serde mirror of `SessionData` (maps with non-string keys become vectors for JSON).
#[derive(Serialize, Deserialize)]
struct Snapshot {
    home_dc: i32,
    dc_options: Vec<DcOption>,
    peers: Vec<PeerInfo>,
    updates_state: UpdatesState,
}

/// The bytes [`MemSession::save`] stores for `d`.
fn snapshot_bytes(d: &SessionData) -> Vec<u8> {
    let snap = Snapshot {
        home_dc: d.home_dc,
        dc_options: d.dc_options.values().cloned().collect(),
        peers: d.peer_infos.values().cloned().collect(),
        updates_state: d.updates_state.clone(),
    };
    serde_json::to_vec(&snap).expect("session state is serializable")
}

#[derive(Default)]
pub struct MemSession {
    data: Mutex<SessionData>,
    /// Set while a sign-out runs ([`MemSession::retire`]) and after it ([`MemSession::wipe`]), and
    /// cleared by [`MemSession::revive`]. While it is set, nothing is stored and no upload sender
    /// is made, so the key of a signed-out account cannot come back.
    signed_out: AtomicBool,
}

impl MemSession {
    fn data(&self) -> std::sync::MutexGuard<'_, SessionData> {
        self.data.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        snapshot_bytes(&self.data())
    }

    pub fn from_bytes(b: &[u8]) -> Result<Self, serde_json::Error> {
        let s: Snapshot = serde_json::from_slice(b)?;
        Ok(Self {
            data: Mutex::new(SessionData {
                home_dc: s.home_dc,
                dc_options: s
                    .dc_options
                    .into_iter()
                    .map(|o| (o.id, o))
                    .collect::<HashMap<_, _>>(),
                peer_infos: s.peers.into_iter().map(|p| (p.id(), p)).collect(),
                updates_state: s.updates_state,
            }),
            signed_out: AtomicBool::new(false),
        })
    }

    /// Load the saved session, or start a fresh one when none is stored.
    pub fn load(store: &dyn SecretStore) -> Result<Self, SecretError> {
        match store.get(KEY_SESSION)? {
            Some(b) => Self::from_bytes(&b).map_err(|e| SecretError::Format(e.to_string())),
            None => Ok(Self::default()),
        }
    }

    /// Store the session, or remove the stored one while the session is wiped. The lock is held
    /// over the store write, so a wipe cannot land between the check and the write.
    pub fn save(&self, store: &dyn SecretStore) -> Result<(), SecretError> {
        let data = self.data();
        if self.is_signed_out() {
            store.remove(KEY_SESSION)
        } else {
            store.put(KEY_SESSION, &snapshot_bytes(&data))
        }
    }

    /// Sign the account out locally: the session becomes a fresh one (no auth keys, no peers, no
    /// updates state) and is not stored again until [`MemSession::revive`].
    pub fn wipe(&self) {
        let mut data = self.data();
        *data = SessionData::default();
        self.signed_out.store(true, Ordering::SeqCst);
    }

    /// A sign-out has started. Until it ends the session keeps its keys, which the sign-out
    /// request still needs, but nothing is stored and no upload sender is made from it.
    pub fn retire(&self) {
        self.signed_out.store(true, Ordering::SeqCst);
    }

    fn is_signed_out(&self) -> bool {
        self.signed_out.load(Ordering::SeqCst)
    }

    /// A sign-in has completed: the session may be stored again.
    pub fn revive(&self) {
        let _data = self.data();
        self.signed_out.store(false, Ordering::SeqCst);
    }
}

impl Session for MemSession {
    type Error = Infallible;

    fn home_dc_id(&self) -> Result<i32, Infallible> {
        Ok(self.data().home_dc)
    }

    fn set_home_dc_id(&self, dc: i32) -> BoxFuture<'_, Result<(), Infallible>> {
        Box::pin(async move {
            self.data().home_dc = dc;
            Ok(())
        })
    }

    fn dc_option(&self, dc: i32) -> Result<Option<DcOption>, Infallible> {
        Ok(self.data().dc_options.get(&dc).cloned())
    }

    fn set_dc_option(&self, o: &DcOption) -> BoxFuture<'_, Result<(), Infallible>> {
        let o = o.clone();
        Box::pin(async move {
            self.data().dc_options.insert(o.id, o);
            Ok(())
        })
    }

    fn peer(&self, p: PeerId) -> BoxFuture<'_, Result<Option<PeerInfo>, Infallible>> {
        Box::pin(async move { Ok(self.data().peer_infos.get(&p).cloned()) })
    }

    fn cache_peer(&self, p: PeerInfo) -> BoxFuture<'_, Result<(), Infallible>> {
        Box::pin(async move {
            self.data()
                .peer_infos
                .entry(p.id())
                .or_insert_with(|| p.clone())
                .extend_info(&p);
            Ok(())
        })
    }

    fn updates_state(&self) -> BoxFuture<'_, Result<UpdatesState, Infallible>> {
        Box::pin(async move { Ok(self.data().updates_state.clone()) })
    }

    fn set_update_state(&self, u: UpdateState) -> BoxFuture<'_, Result<(), Infallible>> {
        Box::pin(async move {
            let mut d = self.data();
            match u {
                UpdateState::All(s) => d.updates_state = s,
                UpdateState::Primary { pts, date, seq } => {
                    d.updates_state.pts = pts;
                    d.updates_state.date = date;
                    d.updates_state.seq = seq;
                }
                UpdateState::Secondary { qts } => d.updates_state.qts = qts,
                UpdateState::Channel { id, pts } => {
                    d.updates_state.channels.retain(|c| c.id != id);
                    d.updates_state.channels.push(ChannelState { id, pts });
                }
            }
            Ok(())
        })
    }
}

// ---------------------------------------------------------------------------------------------
// Transport
// ---------------------------------------------------------------------------------------------

fn map_err(e: InvocationError) -> TgError {
    match e {
        InvocationError::Rpc(r) => TgError::Rpc {
            code: r.code,
            name: r.name,
            value: r.value,
        },
        InvocationError::Io(e) => TgError::Io(e.to_string()),
        other => TgError::Io(other.to_string()),
    }
}

fn other(msg: &str) -> TgError {
    TgError::Other(msg.to_owned())
}

/// The code asked for and not yet used. grammers keeps the hash of its own login token private
/// and can neither send a code again nor name how it was sent, so the calls are made here.
struct PendingCode {
    phone: String,
    hash: String,
    info: CodeInfo,
}

fn code_info(sent: &tl::types::auth::SentCode) -> CodeInfo {
    use tl::enums::auth::{CodeType, SentCodeType};
    let via = match &sent.r#type {
        SentCodeType::App(_) => CodeVia::App,
        SentCodeType::Sms(_)
        | SentCodeType::FragmentSms(_)
        | SentCodeType::FirebaseSms(_)
        | SentCodeType::SmsWord(_)
        | SentCodeType::SmsPhrase(_) => CodeVia::Sms,
        SentCodeType::Call(_) | SentCodeType::FlashCall(_) | SentCodeType::MissedCall(_) => {
            CodeVia::Call
        }
        SentCodeType::EmailCode(_) => CodeVia::Email,
        SentCodeType::SetUpEmailRequired(_) => CodeVia::EmailSetup,
    };
    let next = sent.next_type.as_ref().map(|next| match next {
        CodeType::Sms | CodeType::FragmentSms => CodeVia::Sms,
        CodeType::Call | CodeType::FlashCall | CodeType::MissedCall => CodeVia::Call,
    });
    CodeInfo {
        via,
        next,
        wait_secs: sent
            .timeout
            .and_then(|t| u32::try_from(t).ok())
            .unwrap_or(0),
    }
}

fn login_setup(pending: &PendingCode) -> tl::enums::EmailVerifyPurpose {
    tl::types::EmailVerifyPurposeLoginSetup {
        phone_number: pending.phone.clone(),
        phone_code_hash: pending.hash.clone(),
    }
    .into()
}

fn pending_code(phone: String, answer: tl::enums::auth::SentCode) -> TgResult<PendingCode> {
    match answer {
        tl::enums::auth::SentCode::Code(sent) => Ok(PendingCode {
            phone,
            info: code_info(&sent),
            hash: sent.phone_code_hash,
        }),
        tl::enums::auth::SentCode::Success(_) => Err(other("Telegram signed in without a code")),
        tl::enums::auth::SentCode::PaymentRequired(_) => {
            Err(other("Telegram asks for a payment to send this code"))
        }
    }
}

fn input_channel(c: ChannelRef) -> tl::enums::InputChannel {
    tl::types::InputChannel {
        channel_id: c.id,
        access_hash: c.access_hash,
    }
    .into()
}

fn input_peer(c: ChannelRef) -> tl::enums::InputPeer {
    tl::types::InputPeerChannel {
        channel_id: c.id,
        access_hash: c.access_hash,
    }
    .into()
}

fn message_from(m: tl::enums::Message) -> Option<Message> {
    let tl::enums::Message::Message(m) = m else {
        return None;
    };
    let doc = match m.media {
        Some(tl::enums::MessageMedia::Document(d)) => match d.document {
            Some(tl::enums::Document::Document(doc)) => Some(DocRef {
                id: doc.id,
                access_hash: doc.access_hash,
                file_reference: doc.file_reference,
                dc: doc.dc_id,
                size: doc.size as u64,
                photo_size: None,
            }),
            _ => None,
        },
        Some(tl::enums::MessageMedia::Photo(p)) => match p.photo {
            Some(tl::enums::Photo::Photo(photo)) => photo_ref(photo),
            _ => None,
        },
        _ => None,
    };
    Some(Message {
        id: m.id,
        text: m.message,
        doc,
    })
}

/// The largest downloadable size of an ordinary photo (the inline previews are not files).
fn photo_ref(photo: tl::types::Photo) -> Option<DocRef> {
    let (size, kind) = photo
        .sizes
        .into_iter()
        .filter_map(|size| match size {
            tl::enums::PhotoSize::Size(s) => Some((s.size, s.r#type)),
            tl::enums::PhotoSize::Progressive(s) => {
                s.sizes.into_iter().max().map(|size| (size, s.r#type))
            }
            _ => None,
        })
        .max_by_key(|(size, _)| *size)?;
    Some(DocRef {
        id: photo.id,
        access_hash: photo.access_hash,
        file_reference: photo.file_reference,
        dc: photo.dc_id,
        size: size.max(0) as u64,
        photo_size: Some(kind),
    })
}

fn file_location(doc: &DocRef) -> tl::enums::InputFileLocation {
    let (id, access_hash) = (doc.id, doc.access_hash);
    let file_reference = doc.file_reference.clone();
    match &doc.photo_size {
        Some(size) => tl::types::InputPhotoFileLocation {
            id,
            access_hash,
            file_reference,
            thumb_size: size.clone(),
        }
        .into(),
        None => tl::types::InputDocumentFileLocation {
            id,
            access_hash,
            file_reference,
            thumb_size: String::new(),
        }
        .into(),
    }
}

/// The file name of an ordinary photo, which Telegram keeps as JPEG and without a name.
fn photo_name(sent_at: &str, message_id: i32) -> String {
    let day = sent_at.split('T').next().unwrap_or_default();
    format!("photo-{day}-{message_id}.jpg")
}

fn messages_of(m: tl::enums::messages::Messages) -> Vec<tl::enums::Message> {
    match m {
        tl::enums::messages::Messages::Messages(m) => m.messages,
        tl::enums::messages::Messages::Slice(m) => m.messages,
        tl::enums::messages::Messages::ChannelMessages(m) => m.messages,
        tl::enums::messages::Messages::NotModified(_) => vec![],
    }
}

const DOCUMENT_PAGE_SIZE: usize = 100;
/// The whole listing (finding the chat, every page, every wait) ends by this deadline, before
/// the window's own ten-minute wait does. What was found by then is returned as truncated; if
/// nothing was found the reason is reported instead.
const LISTING_DEADLINE: std::time::Duration = std::time::Duration::from_secs(8 * 60);
const LISTING_TOO_SLOW: &str = "listing the files took too long";
/// Telegram files audio, video, voice notes and animations apart from plain documents, and
/// every one of them was a file in the chat, as is an ordinary photo. Each gets its own filtered
/// walk, merged by message.
const LISTING_FILTERS: usize = 7;

/// How long a sign-out waits for Telegram before wiping the local session regardless.
const LOG_OUT_DEADLINE: std::time::Duration = std::time::Duration::from_secs(10);

fn listing_filter(index: usize) -> tl::enums::MessagesFilter {
    use tl::enums::MessagesFilter as F;
    match index {
        0 => F::InputMessagesFilterDocument,
        1 => F::InputMessagesFilterVideo,
        2 => F::InputMessagesFilterMusic,
        3 => F::InputMessagesFilterVoice,
        4 => F::InputMessagesFilterGif,
        5 => F::InputMessagesFilterRoundVideo,
        _ => F::InputMessagesFilterPhotos,
    }
}

/// The filtered walks a listing needs, as indices of [`listing_filter`].
fn listing_walks(wanted: Wanted) -> Vec<usize> {
    (0..LISTING_FILTERS)
        .filter(|&walk| match walk {
            // anything sent as a file, photos and videos included
            0 => true,
            2 | 3 => wanted.other,
            6 => wanted.photos,
            _ => wanted.videos,
        })
        .collect()
}

/// Walking newest first, whether this message and all older ones are of no interest.
fn ends_walk(id: i32, date: i64, after: i32, since: i64) -> bool {
    id <= after || date < since
}

type DocumentPage = (Vec<ChatDocument>, usize, Option<i32>);

/// A flood wait, or the deadline: the listing stops here but keeps what it already has.
/// The listing reached its deadline while a request was still pending: the walk stops there.
fn listing_too_slow() -> TgError {
    TgError::Io(LISTING_TOO_SLOW.into())
}

fn ends_listing_early(e: &TgError) -> bool {
    matches!(crate::error::classify(e), crate::error::Action::Flood(_))
        || *e == TgError::Io(LISTING_TOO_SLOW.into())
}

async fn fetch_waiting_out_floods<F, Fut>(
    fetch: &mut F,
    offset_id: i32,
    page_size: usize,
    deadline: tokio::time::Instant,
) -> TgResult<DocumentPage>
where
    F: FnMut(i32, usize) -> Fut,
    Fut: std::future::Future<Output = TgResult<DocumentPage>>,
{
    loop {
        if tokio::time::Instant::now() >= deadline {
            return Err(TgError::Io(LISTING_TOO_SLOW.into()));
        }
        // a page still pending at the deadline is given up there, not after it
        let answer = tokio::time::timeout_at(deadline, fetch(offset_id, page_size))
            .await
            .unwrap_or_else(|_| Err(listing_too_slow()));
        match answer {
            Err(e) => match crate::error::classify(&e) {
                crate::error::Action::Flood(secs) => {
                    let wait = std::time::Duration::from_secs(u64::from(secs) + 1);
                    if tokio::time::Instant::now() + wait > deadline {
                        return Err(e);
                    }
                    tracing::info!("listing files: Telegram asked to wait {secs}s");
                    tokio::time::sleep(wait).await;
                }
                _ => return Err(e),
            },
            page => return page,
        }
    }
}

#[cfg(test)]
/// One filtered walk through the history, newest first.
struct Walk {
    documents: Vec<ChatDocument>,
    /// Why the walk stopped before the history ended (a flood wait or the deadline).
    cut: Option<TgError>,
}

#[cfg(test)]
async fn collect_document_pages<F, Fut>(
    limit: usize,
    page_size: usize,
    deadline: tokio::time::Instant,
    fetch: F,
) -> TgResult<Walk>
where
    F: FnMut(i32, usize) -> Fut,
    Fut: std::future::Future<Output = TgResult<DocumentPage>>,
{
    let (mut offset_id, mut documents) = (0, Vec::new());
    let cut = walk_pages(
        limit,
        page_size,
        deadline,
        &mut offset_id,
        &mut documents,
        fetch,
    )
    .await?;
    Ok(Walk { documents, cut })
}

/// Walk on from `offset_id`, adding to `documents`; both are up to date after every page, so
/// an interrupted walk can go on. Returns why it stopped before the history ended, if it did.
async fn walk_pages<F, Fut>(
    limit: usize,
    page_size: usize,
    deadline: tokio::time::Instant,
    offset_id: &mut i32,
    documents: &mut Vec<ChatDocument>,
    mut fetch: F,
) -> TgResult<Option<TgError>>
where
    F: FnMut(i32, usize) -> Fut,
    Fut: std::future::Future<Output = TgResult<DocumentPage>>,
{
    if limit == 0 {
        return Ok(None);
    }
    let page_size = page_size.max(1);
    while documents.len() < limit {
        let (mut page, message_count, last_message_id) =
            match fetch_waiting_out_floods(&mut fetch, *offset_id, page_size, deadline).await {
                Ok(page) => page,
                Err(e) if ends_listing_early(&e) => return Ok(Some(e)),
                Err(e) => return Err(e),
            };
        documents.append(&mut page);
        if documents.len() >= limit {
            documents.truncate(limit);
            break;
        }
        // A filtered search may answer with fewer messages than asked for while older ones
        // remain, so only an empty page ends the history.
        if message_count == 0 {
            break;
        }
        let Some(next_offset) = last_message_id else {
            break;
        };
        if *offset_id != 0 && next_offset >= *offset_id {
            break;
        }
        *offset_id = next_offset;
    }
    Ok(None)
}

type ListingsInProgress =
    std::sync::Mutex<HashMap<(i64, usize, i32, Wanted), Arc<tokio::sync::Mutex<ListingProgress>>>>;

/// How far a listing that ran out of time got, so that the next one goes on from there.
#[derive(Default)]
struct ListingProgress {
    /// The filter being walked, its place in the history and what it found so far.
    filter: usize,
    offset_id: i32,
    walking: Vec<ChatDocument>,
    /// What the filters already walked to their end found.
    merged: std::collections::BTreeMap<i32, ChatDocument>,
}

#[cfg(test)]
/// Walks every filter, then merges the results by message (newest first, once each). `limit`
/// caps each walk and the merged list.
async fn collect_listing<F, Fut>(
    limit: usize,
    page_size: usize,
    filters: usize,
    deadline: tokio::time::Instant,
    fetch: F,
) -> TgResult<ChatListing>
where
    F: FnMut(usize, i32, usize) -> Fut,
    Fut: std::future::Future<Output = TgResult<DocumentPage>>,
{
    let mut progress = ListingProgress::default();
    resume_listing(&mut progress, limit, page_size, filters, deadline, fetch).await
}

/// [`collect_listing`] that keeps its place in `progress` when it is cut short, and clears it
/// once the whole history is listed.
async fn resume_listing<F, Fut>(
    progress: &mut ListingProgress,
    limit: usize,
    page_size: usize,
    filters: usize,
    deadline: tokio::time::Instant,
    mut fetch: F,
) -> TgResult<ChatListing>
where
    F: FnMut(usize, i32, usize) -> Fut,
    Fut: std::future::Future<Output = TgResult<DocumentPage>>,
{
    let mut cut = None;
    while cut.is_none() && progress.filter < filters {
        let filter = progress.filter;
        cut = walk_pages(
            limit,
            page_size,
            deadline,
            &mut progress.offset_id,
            &mut progress.walking,
            |offset_id, size| fetch(filter, offset_id, size),
        )
        .await?;
        if cut.is_none() {
            for document in progress.walking.drain(..) {
                progress
                    .merged
                    .entry(document.message_id)
                    .or_insert(document);
            }
            progress.filter += 1;
            progress.offset_id = 0;
        }
    }
    let truncated = cut.is_some();
    let mut merged = if truncated {
        let mut found = progress.merged.clone();
        for document in &progress.walking {
            found
                .entry(document.message_id)
                .or_insert_with(|| document.clone());
        }
        found
    } else {
        std::mem::take(progress).merged
    };
    if let Some(e) = cut {
        if merged.is_empty() {
            return Err(e);
        }
        tracing::warn!("listing files stopped early: {e}");
    }
    let mut documents: Vec<ChatDocument> =
        std::mem::take(&mut merged).into_values().rev().collect();
    documents.truncate(limit);
    Ok(ChatListing {
        documents,
        truncated,
    })
}

/// Telegram does not let this account read the chat (or did not share the access data for it).
/// The window explains it; the raw reason stays in the log.
fn no_access() -> TgError {
    TgError::rpc(400, "CHAT_FORBIDDEN", None)
}

/// Telegram may send a channel without the access hash needed to read it. Report that instead of
/// panicking.
fn with_access<T>(resolved: Option<T>) -> TgResult<T> {
    resolved.ok_or_else(no_access)
}

const PINNED_SEARCH_LIMIT: i32 = 20;

fn collect_owned_channels(
    dialogs: impl IntoIterator<Item = Option<ChannelRef>>,
) -> Vec<ChannelRef> {
    dialogs.into_iter().flatten().collect()
}

async fn collect_pinned_pages<F, Fut>(
    page_size: usize,
    mut fetch: F,
) -> crate::transport::TgResult<Vec<Message>>
where
    F: FnMut(i32) -> Fut,
    Fut: std::future::Future<Output = crate::transport::TgResult<Vec<Message>>>,
{
    let mut messages = Vec::new();
    let mut offset_id = 0;
    loop {
        let page = fetch(offset_id).await?;
        let page_len = page.len();
        let Some(next_offset) = page.last().map(|message| message.id) else {
            break;
        };
        if offset_id != 0 && next_offset >= offset_id {
            break;
        }
        messages.extend(page);
        if page_len < page_size {
            break;
        }
        offset_id = next_offset;
    }
    Ok(messages)
}

/// The id Telegram gave the message sent with `random_id`: the answer ties the two together in
/// an UpdateMessageID, so another message in the same answer is never taken for ours.
fn sent_message_id(updates: &[tl::enums::Update], random_id: i64) -> Option<i32> {
    updates.iter().find_map(|u| match u {
        tl::enums::Update::MessageId(m) if m.random_id == random_id => Some(m.id),
        _ => None,
    })
}

/// Settings of the upload connections. The library's own retry would swallow the first reset
/// (it sleeps a second and sends the request again), so the pool controller would never see it;
/// here errors come straight back and the lane is parked and the pool halved.
pub fn upload_connection_params() -> ConnectionParams {
    ConnectionParams {
        retry_policy: Box::new(grammers_mtsender::NoRetries),
        ..Default::default()
    }
}

/// The library sleeps a FLOOD_WAIT of up to a minute inside the request, which our timeouts
/// would then count as silence (a false stall and a pointless rebuild). This policy lets the
/// flood come back as an error, so the storage layer sleeps it outside every timer, and keeps
/// the library's single retry of a first I/O error.
struct SurfaceFloods;

impl grammers_mtsender::RetryPolicy for SurfaceFloods {
    fn should_retry(
        &self,
        ctx: &grammers_mtsender::RetryContext,
    ) -> std::ops::ControlFlow<(), std::time::Duration> {
        match ctx.error {
            InvocationError::Io(_) if ctx.fail_count.get() <= 1 => {
                std::ops::ControlFlow::Continue(std::time::Duration::from_secs(1))
            }
            _ => std::ops::ControlFlow::Break(()),
        }
    }
}

/// Settings of the main connection.
pub fn main_connection_params() -> ConnectionParams {
    ConnectionParams {
        retry_policy: Box::new(SurfaceFloods),
        ..Default::default()
    }
}

/// A proxy address nothing can connect to: what a proxy that cannot be used turns into, so that
/// it never means a direct connection.
const NO_PROXY_USABLE: &str = "socks5://[::1]:0";
/// How long the Test button waits for Telegram.
const PROXY_TEST_TIMEOUT: Duration = Duration::from_secs(20);

/// The proxy in use, if the person turned one on.
type ProxyRoute = Option<Result<Relay, ProxyError>>;

fn proxy_route(settings: Option<&ProxySettings>) -> ProxyRoute {
    settings
        .filter(|settings| settings.enabled)
        .map(|settings| Relay::start(settings.clone()))
}

fn url_of(route: &ProxyRoute) -> Option<String> {
    route.as_ref().map(|route| match route {
        Ok(relay) => relay_url(relay),
        Err(_) => NO_PROXY_USABLE.to_owned(),
    })
}

/// The library's `proxy_url` for a relay. Its user and password are URL-safe.
fn relay_url(relay: &Relay) -> String {
    let at = relay.settings();
    let address = std::net::SocketAddr::new(
        at.host.parse().expect("the relay listens on an address"),
        at.port,
    );
    format!("socks5://{}:{}@{address}", at.user, at.password)
}

/// Our message among the ones in a sendMedia answer: the one Telegram tied to our random_id, or,
/// when the answer carries no such tie, the one with our caption.
fn pick_sent_message(
    sent: Option<i32>,
    caption: &str,
    candidates: impl IntoIterator<Item = Message>,
) -> Option<Message> {
    candidates.into_iter().find(|message| match sent {
        Some(id) => message.id == id,
        None => message.text == caption,
    })
}

fn updates_list(u: tl::enums::Updates) -> Vec<tl::enums::Update> {
    match u {
        tl::enums::Updates::Updates(u) => u.updates,
        tl::enums::Updates::Combined(u) => u.updates,
        tl::enums::Updates::UpdateShort(u) => vec![u.update],
        _ => vec![],
    }
}

fn is_login_token_update(u: &UpdatesLike) -> bool {
    let is = |x: &tl::enums::Update| matches!(x, tl::enums::Update::LoginToken);
    match u {
        UpdatesLike::Updates(tl::enums::Updates::UpdateShort(s)) => is(&s.update),
        UpdatesLike::Updates(tl::enums::Updates::Updates(s)) => s.updates.iter().any(is),
        UpdatesLike::Updates(tl::enums::Updates::Combined(s)) => s.updates.iter().any(is),
        _ => false,
    }
}

fn token_result(t: tl::enums::auth::LoginToken) -> LoginToken {
    match t {
        tl::enums::auth::LoginToken::Token(t) => LoginToken::Token {
            token: t.token,
            expires: i64::from(t.expires),
        },
        tl::enums::auth::LoginToken::MigrateTo(m) => LoginToken::MigrateTo {
            dc: m.dc_id,
            token: m.token,
        },
        // The home DC is only known from where the token was imported (see `import_result`).
        tl::enums::auth::LoginToken::Success(_) => LoginToken::Success { dc: None },
    }
}

/// A token imported on `dc`: when that succeeds the account lives there, whatever its profile
/// (a user without a photo still has a home data center).
fn import_result(dc: i32, t: tl::enums::auth::LoginToken) -> LoginToken {
    match token_result(t) {
        LoginToken::Success { .. } => LoginToken::Success { dc: Some(dc) },
        other => other,
    }
}

/// Record what an `importLoginToken` on `dc` means for the session's home data center: the
/// account lives on `dc` when the import succeeds, and also when it stops at the 2FA password
/// (`SESSION_PASSWORD_NEEDED`), since `account.getPassword` and `auth.checkPassword` must reach
/// the data center that holds the pending login.
async fn settle_import(
    session: &MemSession,
    dc: i32,
    r: TgResult<tl::enums::auth::LoginToken>,
) -> TgResult<LoginToken> {
    let out = r.map(|t| import_result(dc, t));
    let home = match &out {
        Ok(LoginToken::Success { dc: Some(home) }) => Some(*home),
        Err(e) if e.name() == Some("SESSION_PASSWORD_NEEDED") => Some(dc),
        _ => None,
    };
    if let Some(home) = home {
        let _ = session.set_home_dc_id(home).await;
    }
    out
}

/// Extra connections (own senders to the home data centre) that only carry file chunks, the way
/// official clients keep separate upload connections: one connection is capped by Telegram, so
/// chunks of a large part are spread over several (see [`crate::lanes`]).
const UPLOAD_SENDERS: usize = crate::lanes::MAX_UPLOAD_CONNECTIONS - 1;

/// A private copy of the session for one upload sender, or `None` while the home data centre
/// has no authorization key (not signed in): an upload sender must never create a key of its own.
///
/// A sender pool writes the session it runs on (data centre addresses, and a brand new key when
/// the server forgot the old one). The upload senders run on copies, so nothing they do can reach
/// the main session, which is the one saved to the secret store.
fn upload_session(main: &MemSession) -> Option<(MemSession, [u8; 256])> {
    if main.is_signed_out() {
        return None;
    }
    let key = {
        let d = main.data();
        d.dc_options.get(&d.home_dc).and_then(|o| o.auth_key)?
    };
    let copy = MemSession::from_bytes(&main.to_bytes()).ok()?;
    Some((copy, key))
}

/// The upload senders, built from the session as it was when they were made.
struct UploadLanes {
    key: [u8; 256],
    clients: Vec<Client>,
    /// The pool behind each client, to drop one connection that keeps stalling.
    pools: Vec<SenderPoolFatHandle>,
    /// The tasks running the pools, stopped outright when the proxy changes.
    runners: Vec<tokio::task::AbortHandle>,
}

impl UploadLanes {
    fn quit(&self) {
        for client in &self.clients {
            client.disconnect();
        }
    }
}

/// The main connection's pool: the client that talks through it, and the task that runs it.
struct MainPool {
    client: Client,
    runner: tokio::task::JoinHandle<()>,
}

/// Start a pool for the main connection on `session`, with the task that runs it and the task that
/// drains its updates. Nothing connects until the first request.
fn spawn_main_pool(
    api_id: i32,
    session: Arc<MemSession>,
    login_update: Arc<Notify>,
    proxy_url: Option<String>,
) -> MainPool {
    let params = ConnectionParams {
        proxy_url,
        ..main_connection_params()
    };
    let SenderPool {
        runner,
        handle,
        mut updates,
    } = SenderPool::with_configuration(session, api_id, params);
    let client = Client::new(handle);
    let runner = tokio::spawn(runner.run());
    tokio::spawn(async move {
        // the pool's update channel is bounded: it must always be drained
        while let Some(u) = updates.recv().await {
            if is_login_token_update(&u) {
                login_update.notify_one();
            }
        }
    });
    MainPool { client, runner }
}

pub struct GrammersTransport {
    /// The main connection's pool. A pool whose connection is stuck is replaced (`rebuild_main`).
    main: Mutex<MainPool>,
    /// What every connection goes through. Locked after `main` or `uploaders`, never before.
    proxy: Mutex<ProxyRoute>,
    /// Upload-only senders (see [`UPLOAD_SENDERS`]), made on the first chunk once signed in and
    /// made again when the main session's key changes (a new sign-in).
    uploaders: Mutex<Option<UploadLanes>>,
    upload_slots: Arc<tokio::sync::Semaphore>,
    /// One extra serialized chunk copy across the transport at most.
    hedge_slots: Arc<tokio::sync::Semaphore>,
    /// Listings cut short, by dialog and limit: the next call for one goes on from there.
    listings: ListingsInProgress,
    /// Chats already looked up: finding one walks the whole dialog list, which Telegram
    /// rate limits.
    peers: std::sync::Mutex<HashMap<i64, PeerRef>>,
    /// Which upload senders are parked after a flood wait or a connection error.
    lanes: crate::lanes::LaneBoard,
    upload_control: crate::lanes::UploadController,
    upload_control_update: Mutex<()>,
    main_stalls: crate::lanes::StallWatch,
    /// Stall episodes of each upload connection; a connection that stalls twice is rebuilt.
    lane_stalls: crate::lanes::LaneStalls,
    /// Answers seen per upload connection: a chunk is stuck only when its connection is silent.
    lane_progress: Vec<crate::lanes::Progress>,
    confirmed_upload_bytes: AtomicU64,
    resent_upload_copies: AtomicU64,
    resend_tracker: UploadResendTracker,
    flood_waits: AtomicU64,
    chunk_permit_wait_ns: AtomicU64,
    chunk_permit_wait_count: AtomicU64,
    chunk_permit_wait_max_ns: AtomicU64,
    api_id: i32,
    session: Arc<MemSession>,
    secrets: Arc<dyn SecretStore>,
    code: tokio::sync::Mutex<Option<PendingCode>>,
    password: tokio::sync::Mutex<Option<PasswordToken>>,
    login_update: Arc<Notify>,
}

impl GrammersTransport {
    /// Start the connection pool. Must be called inside a Tokio runtime. Nothing connects
    /// until the first request.
    pub fn start(api_id: i32, session: Arc<MemSession>, secrets: Arc<dyn SecretStore>) -> Self {
        let login_update = Arc::new(Notify::new());
        // A stored proxy that cannot be read counts as one that cannot be used.
        let proxy = ProxySettings::load(&*secrets)
            .map_or(Some(Err(ProxyError::Unreachable)), |saved| {
                proxy_route(saved.as_ref())
            });
        Self {
            main: Mutex::new(spawn_main_pool(
                api_id,
                session.clone(),
                login_update.clone(),
                url_of(&proxy),
            )),
            proxy: Mutex::new(proxy),
            uploaders: Mutex::new(None),
            upload_slots: Arc::new(tokio::sync::Semaphore::new(
                crate::lanes::MAX_UPLOAD_CHUNKS_IN_FLIGHT,
            )),
            hedge_slots: Arc::new(tokio::sync::Semaphore::new(1)),
            listings: Default::default(),
            peers: Default::default(),
            lanes: crate::lanes::LaneBoard::new(UPLOAD_SENDERS),
            upload_control: crate::lanes::UploadController::default(),
            upload_control_update: Mutex::new(()),
            main_stalls: Default::default(),
            lane_stalls: Default::default(),
            lane_progress: (0..crate::lanes::MAX_UPLOAD_CONNECTIONS)
                .map(|_| crate::lanes::Progress::default())
                .collect(),
            confirmed_upload_bytes: AtomicU64::new(0),
            resent_upload_copies: AtomicU64::new(0),
            resend_tracker: UploadResendTracker::default(),
            flood_waits: AtomicU64::new(0),
            chunk_permit_wait_ns: AtomicU64::new(0),
            chunk_permit_wait_count: AtomicU64::new(0),
            chunk_permit_wait_max_ns: AtomicU64::new(0),
            api_id,
            session,
            secrets,
            code: Default::default(),
            password: Default::default(),
            login_update,
        }
    }

    /// The `proxy_url` of a connection made now.
    fn proxy_url(&self) -> Option<String> {
        url_of(&self.proxy.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Whether connections are to go through a proxy, one that cannot be used included.
    pub fn proxied(&self) -> bool {
        self.proxy
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some()
    }

    /// Put every connection behind `settings`, or back to direct with `None` or a switched-off
    /// one, at once. On an error nothing connects until the proxy changes again. Must be called
    /// inside a Tokio runtime.
    pub fn set_proxy(&self, settings: Option<&ProxySettings>) -> Result<(), ProxyError> {
        let route = proxy_route(settings);
        // Off and still off, as when the fields are typed with the switch off: nothing to cut.
        if route.is_none() && !self.proxied() {
            return Ok(());
        }
        let result = match &route {
            Some(Err(error)) => Err(*error),
            _ => Ok(()),
        };
        // dropping the old relay closes what went through it
        drop(std::mem::replace(
            &mut *self.proxy.lock().unwrap_or_else(PoisonError::into_inner),
            route,
        ));
        self.rebuild_main();
        let lanes = self
            .uploaders
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(lanes) = lanes {
            // a sender stuck in a connect would not answer a polite disconnect
            for runner in &lanes.runners {
                runner.abort();
            }
        }
        result
    }

    /// Whether Telegram answers through `settings`, on a connection of its own with a key of its
    /// own, whether or not they are switched on.
    pub async fn test_proxy(&self, settings: &ProxySettings) -> Result<(), ProxyError> {
        let relay = Relay::start(settings.clone())?;
        // the account's data centres, without its keys
        let mut data = {
            let session = self.session.data();
            SessionData {
                home_dc: session.home_dc,
                dc_options: session.dc_options.clone(),
                ..SessionData::default()
            }
        };
        for option in data.dc_options.values_mut() {
            option.auth_key = None;
        }
        let session = Arc::new(MemSession {
            data: Mutex::new(data),
            signed_out: AtomicBool::new(false),
        });
        let params = ConnectionParams {
            proxy_url: Some(relay_url(&relay)),
            ..upload_connection_params()
        };
        let SenderPool {
            runner,
            handle,
            mut updates,
        } = SenderPool::with_configuration(session, self.api_id, params);
        let runner = tokio::spawn(runner.run());
        tokio::spawn(async move { while updates.recv().await.is_some() {} });
        let client = Client::new(handle);
        let answer = tokio::time::timeout(
            PROXY_TEST_TIMEOUT,
            client.invoke(&tl::functions::help::GetNearestDc {}),
        )
        .await;
        runner.abort();
        match answer {
            Ok(Ok(_)) => Ok(()),
            _ => Err(relay.last_failure().unwrap_or(ProxyError::NoAnswer)),
        }
    }

    /// The main connection's client, through its current pool.
    fn client(&self) -> Client {
        self.main
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .client
            .clone()
    }

    /// Replace the main connection's pool with a fresh one. The old runner is aborted, which drops
    /// its connections and every request it still holds, so their callers get an error and try
    /// again on the fresh pool. Aborting is what makes this work when the old runner is stuck in a
    /// connect or a handshake: it serves its queue one request at a time, so a disconnect sent to
    /// it would wait behind the stuck connect and never be served.
    fn rebuild_main(&self) {
        // The proxy is read under this lock, so a pool made with an older one cannot land after
        // the pool of a newer one.
        let mut main = self.main.lock().unwrap_or_else(PoisonError::into_inner);
        let fresh = spawn_main_pool(
            self.api_id,
            self.session.clone(),
            self.login_update.clone(),
            self.proxy_url(),
        );
        let stuck = std::mem::replace(&mut *main, fresh);
        stuck.runner.abort();
    }

    /// The connection that carries a chunk planned for `lane`, and the lane it really is: the
    /// main one (0) or an upload sender. Upload senders are (re)made here from a copy of the
    /// current session; without a key the chunk goes over the main connection and is counted,
    /// parked and judged as the main connection's.
    fn upload_client(&self, lane: usize) -> (usize, Client) {
        if lane == 0 {
            return (0, self.client());
        }
        let mut lanes = self
            .uploaders
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let current = {
            let d = self.session.data();
            d.dc_options.get(&d.home_dc).and_then(|o| o.auth_key)
        };
        if lanes.as_ref().map(|l| Some(l.key)) != Some(current) {
            if let Some(old) = lanes.take() {
                old.quit();
            }
            *lanes = self.make_upload_lanes();
            if let Some(made) = lanes.as_ref() {
                tracing::info!("uploading over {} connections", made.clients.len() + 1);
            }
        }
        let lane = crate::lanes::effective_lane(lane, lanes.as_ref().map(|l| l.clients.len()));
        match lanes.as_ref() {
            Some(l) if lane != 0 => (lane, l.clients[lane - 1].clone()),
            _ => (0, self.client()),
        }
    }

    fn make_upload_lanes(&self) -> Option<UploadLanes> {
        let mut key = None;
        let mut clients = Vec::new();
        let mut pools = Vec::new();
        let mut runners = Vec::new();
        let proxy_url = self.proxy_url();
        for _ in 0..UPLOAD_SENDERS {
            let (session, k) = upload_session(&self.session)?;
            key = Some(k);
            let session = Arc::new(session);
            let SenderPool {
                runner,
                handle,
                mut updates,
            } = SenderPool::with_configuration(
                session.clone(),
                self.api_id,
                ConnectionParams {
                    proxy_url: proxy_url.clone(),
                    ..upload_connection_params()
                },
            );
            runners.push(tokio::spawn(runner.run()).abort_handle());
            // the pool's update channel is bounded: it must always be drained
            tokio::spawn(async move { while updates.recv().await.is_some() {} });
            pools.push(handle.clone());
            clients.push(Client::new(handle));
        }
        Some(UploadLanes {
            key: key?,
            clients,
            pools,
            runners,
        })
    }

    /// Write the session (auth keys, home DC) to the secret store, or remove the stored one after
    /// a sign-out.
    pub fn save_session(&self) -> Result<(), SecretError> {
        self.session.save(&*self.secrets)
    }

    pub fn disconnect(&self) {
        self.client().disconnect();
        self.stop_upload_lanes();
    }

    fn stop_upload_lanes(&self) {
        if let Some(lanes) = self
            .uploaders
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            lanes.quit();
        }
    }

    /// A flood wait says nothing about its scope (connection, account or method), so the whole
    /// wait is applied to every connection.
    fn pause_on_flood(&self, error: &TgError) {
        if let Some(wait) = crate::lanes::flood_wait(error) {
            let now = crate::lanes::now();
            if self.lanes.pause_left(now).is_none() {
                self.flood_waits.fetch_add(1, Ordering::Relaxed);
            }
            self.lanes.pause_all(now + wait);
        }
    }

    fn report_failed_chunk(&self, lane: usize, error: &TgError, stalled: bool) -> Option<TgError> {
        match crate::lanes::on_chunk_failure(lane, error) {
            Some(wait) => {
                self.note_upload_failure(error, stalled);
                let now = crate::lanes::now();
                self.lanes.park(lane, now + wait);
                self.pause_on_flood(error);
                tracing::debug!(
                    "upload connection {lane} parked for {wait:?}: {error:?}; {} parked",
                    self.lanes.parked(now) + 1
                );
                None
            }
            None if crate::lanes::rebuilds_upload_connection(lane, error) => {
                // the senders are made again from the session on the next chunk
                self.stop_upload_lanes();
                Some(TgError::Io(format!(
                    "upload connection {lane} lost its authorization; it is rebuilt from the session"
                )))
            }
            None => {
                self.note_upload_failure(error, stalled);
                self.pause_on_flood(error);
                Some(error.clone())
            }
        }
    }

    /// A chunk on `lane` got no answer. The main connection's stalls count towards its rebuild;
    /// an upload connection that stalls twice in separate episodes is dropped, so it reconnects.
    fn stalled_connection(&self, lane: usize) {
        if lane == 0 {
            self.main_call_stalled();
            return;
        }
        let verdict = self.lane_stalls.stalled(lane, crate::lanes::now());
        if matches!(
            verdict,
            crate::lanes::StallVerdict::Rebuild | crate::lanes::StallVerdict::StillStuck
        ) {
            let home = self.session.data().home_dc;
            tracing::warn!(
                "upload connection {lane} stalled in two separate episodes; dropping it (dc {home}) to reconnect"
            );
            let lanes = self
                .uploaders
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if let Some(pool) = lanes.as_ref().and_then(|l| l.pools.get(lane - 1)) {
                pool.thin.disconnect_from_dc(home);
            }
        }
    }

    /// A smaller pool stops picking the senders above it; close them so their sockets are freed.
    /// They are made again when the pool grows back to them.
    fn close_idle_upload_lanes(&self, connections: usize) {
        let lanes = self
            .uploaders
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(lanes) = lanes.as_ref() {
            let home = self.session.data().home_dc;
            let idle = crate::lanes::idle_upload_lanes(connections, lanes.pools.len());
            for pool in &lanes.pools[idle] {
                pool.thin.disconnect_from_dc(home);
            }
        }
    }

    fn note_upload_failure(&self, error: &TgError, stalled: bool) {
        let _update = self
            .upload_control_update
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if stalled
            && let Some((old_window, new_window)) =
                self.upload_control.stalled_at(crate::lanes::now())
        {
            tracing::info!(
                old_window,
                new_window,
                "upload window cut after a stall episode"
            );
        }
        if crate::lanes::cuts_pool(error, stalled)
            && let Some((old, new)) = if crate::lanes::flood_wait(error).is_some() {
                self.upload_control.flooded_at(crate::lanes::now())
            } else {
                self.upload_control.failed()
            }
        {
            self.lanes.set_connections(new);
            self.close_idle_upload_lanes(new);
            crate::lanes::log_connection_change(
                old,
                new,
                &format!("{error}; no growth for {:?}", crate::lanes::GROWTH_COOLDOWN),
            );
        }
    }

    fn note_upload_success(&self, bytes: usize, started: std::time::Instant) {
        self.confirmed_upload_bytes
            .fetch_add(bytes as u64, Ordering::Relaxed);
        let _update = self
            .upload_control_update
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(adjustment) = self
            .upload_control
            .succeeded(bytes, started, crate::lanes::now())
        {
            if adjustment.old_connections != adjustment.new_connections {
                self.lanes.set_connections(adjustment.new_connections);
            }
            tracing::info!(
                old_connections = adjustment.old_connections,
                new_connections = adjustment.new_connections,
                old_window = adjustment.old_window,
                new_window = adjustment.new_window,
                reason = adjustment.reason,
                "adaptive upload window changed"
            );
        }
    }

    async fn upload_chunk_on_lane(
        &self,
        lane: usize,
        client: Client,
        chunk: UploadChunk,
        bytes: Arc<Vec<u8>>,
    ) -> ChunkAttempt {
        let payload = bytes.clone();
        let call = async move {
            if chunk.big {
                client
                    .invoke(&tl::functions::upload::SaveBigFilePart {
                        file_id: chunk.file_id,
                        file_part: chunk.part as i32,
                        file_total_parts: chunk.total_parts as i32,
                        bytes: payload.as_ref().clone(),
                    })
                    .await
                    .map_err(map_err)
            } else {
                client
                    .invoke(&tl::functions::upload::SaveFilePart {
                        file_id: chunk.file_id,
                        file_part: chunk.part as i32,
                        bytes: payload.as_ref().clone(),
                    })
                    .await
                    .map_err(map_err)
            }
        };
        let stall = crate::lanes::chunk_stall(&self.lane_progress[lane], bytes.len());
        match crate::lanes::answer_within_bytes(&self.lane_progress[lane], stall, bytes.len(), call)
            .await
        {
            Some(Ok(ok)) => Ok((lane, ok, false)),
            Some(Err(error)) => Err((lane, error, false)),
            None => {
                tracing::warn!(
                    "upload connection {lane}: chunk {} got no answer within {stall:?}; sending it on another connection",
                    chunk.part
                );
                self.stalled_connection(lane);
                Err((
                    lane,
                    TgError::Io(format!(
                        "chunk {} got no answer within {stall:?}",
                        chunk.part
                    )),
                    true,
                ))
            }
        }
    }
}

impl GrammersTransport {
    async fn dialog_peer(&self, dialog: i64, deadline: tokio::time::Instant) -> TgResult<PeerRef> {
        let lock = || self.peers.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(peer) = lock().get(&dialog) {
            return Ok(*peer);
        }
        let id = PeerId::from_bot_api_dialog_id(dialog)
            .ok_or_else(|| other("invalid selected dialog"))?;
        let client = self.client();
        let mut dialogs = client.iter_dialogs();
        loop {
            let next = tokio::time::timeout_at(deadline, dialogs.next())
                .await
                .map_err(|_| listing_too_slow())?;
            let Some(entry) = next.map_err(map_err)? else {
                tracing::warn!("the selected dialog is no longer in the dialog list");
                return Err(no_access());
            };
            if entry.peer_id() == id {
                let resolved = tokio::time::timeout_at(deadline, entry.peer().to_ref())
                    .await
                    .map_err(|_| listing_too_slow())?
                    .map_err(|e| other(&e.to_string()))?;
                let peer = with_access(resolved)?;
                lock().insert(dialog, peer);
                return Ok(peer);
            }
        }
    }

    /// The files of `dialog` newer than message `after` (0: the whole history).
    async fn listing_after(
        &self,
        dialog: i64,
        limit: usize,
        after: i32,
        wanted: Wanted,
    ) -> TgResult<ChatListing> {
        let deadline = tokio::time::Instant::now() + LISTING_DEADLINE;
        let peer = self.dialog_peer(dialog, deadline).await?;
        let walks = &listing_walks(wanted);
        let kept = self
            .listings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry((dialog, limit, after, wanted))
            .or_default()
            .clone();
        // a second listing of the same chat meanwhile starts from the newest, on its own
        let mut own = ListingProgress::default();
        let mut shared = kept.try_lock().ok();
        let progress = shared.as_deref_mut().unwrap_or(&mut own);
        resume_listing(
            progress,
            limit,
            DOCUMENT_PAGE_SIZE,
            walks.len(),
            deadline,
            |filter, offset_id, page_size| async move {
                // Telegram filters for files itself, so text messages cost no calls.
                let mut messages = self
                    .client()
                    .search_messages(peer)
                    .filter(listing_filter(walks[filter]))
                    .offset_id(offset_id)
                    .limit(page_size);
                let mut documents = Vec::new();
                let mut message_count = 0;
                let mut last_message_id = None;
                while let Some(message) = messages.next().await.map_err(map_err)? {
                    // newest first: reaching what is already known ends the walk
                    if ends_walk(
                        message.id(),
                        message.date().as_second(),
                        after,
                        wanted.since,
                    ) {
                        message_count = 0;
                        break;
                    }
                    message_count += 1;
                    last_message_id = Some(message.id());
                    let owned = crate::storage::is_telefs_caption(message.text());
                    let found = match message.media() {
                        Some(grammers_client::media::Media::Document(document)) => {
                            let name = document
                                .name()
                                .filter(|name| !name.is_empty())
                                .map(str::to_owned)
                                .unwrap_or_else(|| format!("document-{}", message.id()));
                            Some((
                                name,
                                document.size().unwrap_or_default() as u64,
                                document.mime_type().map(str::to_owned),
                            ))
                        }
                        Some(grammers_client::media::Media::Photo(photo)) => {
                            match photo.raw.photo {
                                Some(tl::enums::Photo::Photo(photo)) => {
                                    photo_ref(photo).map(|photo| {
                                        (
                                            photo_name(&message.date().to_string(), message.id()),
                                            photo.size,
                                            Some("image/jpeg".to_owned()),
                                        )
                                    })
                                }
                                _ => None,
                            }
                        }
                        _ => None,
                    };
                    if let Some((name, size, mime_type)) = found
                        && wanted.keeps(&name, mime_type.as_deref())
                    {
                        documents.push(ChatDocument {
                            message_id: message.id(),
                            name,
                            size,
                            mime_type,
                            telefs_owned: owned,
                        });
                    }
                }
                Ok((documents, message_count, last_message_id))
            },
        )
        .await
    }
}

impl Transport for GrammersTransport {
    fn session_bytes(&self) -> Option<Vec<u8>> {
        Some(self.session.to_bytes())
    }

    fn upload_slots(&self) -> Arc<tokio::sync::Semaphore> {
        self.upload_slots.clone()
    }

    fn adaptive_upload_window(&self) -> Arc<crate::lanes::UploadWindow> {
        self.upload_control.window()
    }

    fn signed_in(&self) {
        self.session.revive();
    }

    fn main_call_stalled(&self) {
        let home = self.session.data().home_dc;
        match self.main_stalls.episode(std::time::Instant::now()) {
            crate::lanes::StallVerdict::Noted => {}
            crate::lanes::StallVerdict::Rebuild => {
                tracing::warn!(
                    "main connection stalled in two separate episodes within two minutes; replacing its pool (dc {home}) to reconnect"
                );
                self.rebuild_main();
            }
            crate::lanes::StallVerdict::StillStuck => {
                tracing::warn!(
                    "main connection stalled again right after a rebuild (dc {home}); its new pool may be stuck too. Replacing it again"
                );
                self.rebuild_main();
            }
        }
    }

    fn flood_wait_remaining(&self) -> Duration {
        self.lanes
            .pause_left(crate::lanes::now())
            .unwrap_or_default()
    }

    fn note_flood_wait(&self) {
        self.flood_waits.fetch_add(1, Ordering::Relaxed);
    }

    fn upload_stats(&self) -> UploadTransportStats {
        let total_connections = self.upload_control.connections().clamp(
            crate::lanes::MIN_UPLOAD_CONNECTIONS,
            crate::lanes::MAX_UPLOAD_CONNECTIONS,
        );
        let lanes = &self.lane_progress[..total_connections];
        let mut per_connection_chunks_in_flight = [0; crate::lanes::MAX_UPLOAD_CONNECTIONS];
        for (slot, lane) in per_connection_chunks_in_flight.iter_mut().zip(lanes) {
            *slot = lane.in_flight();
        }
        let chunks_in_flight = per_connection_chunks_in_flight[..total_connections]
            .iter()
            .sum();
        let busy_connections = lanes.iter().filter(|lane| lane.in_flight() > 0).count();
        let mut round_trips: Vec<_> = lanes
            .iter()
            .flat_map(crate::lanes::Progress::take_round_trip_samples)
            .collect();
        let (median_chunk_rtt, p95_chunk_rtt) =
            crate::lanes::percentiles(&mut round_trips).unwrap_or_default();
        UploadTransportStats {
            confirmed_bytes: self.confirmed_upload_bytes.load(Ordering::Relaxed),
            chunks_in_flight,
            busy_connections,
            total_connections,
            median_chunk_rtt,
            p95_chunk_rtt,
            flood_waits: self.flood_waits.load(Ordering::Relaxed),
            flood_wait_remaining: self
                .lanes
                .pause_left(crate::lanes::now())
                .unwrap_or_default(),
            chunk_permit_wait_total: Duration::from_nanos(
                self.chunk_permit_wait_ns.load(Ordering::Relaxed),
            ),
            chunk_permit_wait_count: self.chunk_permit_wait_count.load(Ordering::Relaxed),
            chunk_permit_wait_max: Duration::from_nanos(
                self.chunk_permit_wait_max_ns.swap(0, Ordering::Relaxed),
            ),
            per_connection_chunks_in_flight,
            resent_copies: self.resent_upload_copies.load(Ordering::Relaxed),
        }
    }

    fn record_chunk_permit_wait(&self, wait: Duration) {
        let nanos = wait.as_nanos().min(u64::MAX as u128) as u64;
        self.chunk_permit_wait_ns
            .fetch_add(nanos, Ordering::Relaxed);
        self.chunk_permit_wait_count.fetch_add(1, Ordering::Relaxed);
        self.chunk_permit_wait_max_ns
            .fetch_max(nanos, Ordering::Relaxed);
    }

    async fn is_authorized(&self) -> TgResult<bool> {
        self.client().is_authorized().await.map_err(map_err)
    }

    async fn export_login_token(&self, api_id: i32, api_hash: &str) -> TgResult<LoginToken> {
        let r = self
            .client()
            .invoke(&tl::functions::auth::ExportLoginToken {
                api_id,
                api_hash: api_hash.to_owned(),
                except_ids: vec![],
            })
            .await
            .map_err(map_err)?;
        Ok(token_result(r))
    }

    async fn import_login_token(&self, dc: i32, token: Vec<u8>) -> TgResult<LoginToken> {
        let r = self
            .client()
            .invoke_in_dc(dc, &tl::functions::auth::ImportLoginToken { token })
            .await
            .map_err(map_err);
        settle_import(&self.session, dc, r).await
    }

    async fn login_token_update(&self) {
        self.login_update.notified().await;
    }

    async fn request_code(&self, phone: &str, api_hash: &str) -> TgResult<()> {
        let request = tl::functions::auth::SendCode {
            phone_number: phone.to_owned(),
            api_id: self.api_id,
            api_hash: api_hash.to_owned(),
            settings: tl::types::CodeSettings {
                allow_flashcall: false,
                current_number: false,
                allow_app_hash: false,
                allow_missed_call: false,
                allow_firebase: false,
                logout_tokens: None,
                token: None,
                app_sandbox: None,
                unknown_number: false,
            }
            .into(),
        };
        let answer = match self.client().invoke(&request).await {
            // PHONE_MIGRATE: the account lives on another data centre
            Err(InvocationError::Rpc(e)) if e.code == 303 => {
                if let Some(dc) = e.value {
                    let _ = self.session.set_home_dc_id(dc as i32).await;
                }
                self.client().invoke(&request).await
            }
            answer => answer,
        };
        let pending = pending_code(phone.to_owned(), answer.map_err(map_err)?)?;
        *self.code.lock().await = Some(pending);
        Ok(())
    }

    async fn code_info(&self) -> Option<CodeInfo> {
        self.code.lock().await.as_ref().map(|pending| pending.info)
    }

    async fn resend_code(&self) -> TgResult<()> {
        let mut guard = self.code.lock().await;
        let pending = guard
            .as_ref()
            .ok_or_else(|| other("no login code was requested"))?;
        let phone = pending.phone.clone();
        let answer = self
            .client()
            .invoke(&tl::functions::auth::ResendCode {
                phone_number: phone.clone(),
                phone_code_hash: pending.hash.clone(),
                reason: None,
            })
            .await
            .map_err(map_err)?;
        *guard = Some(pending_code(phone, answer)?);
        Ok(())
    }

    async fn send_login_email(&self, email: &str) -> TgResult<()> {
        let mut guard = self.code.lock().await;
        let pending = guard
            .as_mut()
            .ok_or_else(|| other("no login code was requested"))?;
        self.client()
            .invoke(&tl::functions::account::SendVerifyEmailCode {
                purpose: login_setup(pending),
                email: email.to_owned(),
            })
            .await
            .map_err(map_err)?;
        pending.info.via = CodeVia::EmailSetupSent;
        Ok(())
    }

    async fn confirm_login_email(&self, code: &str) -> TgResult<()> {
        let mut guard = self.code.lock().await;
        let pending = guard
            .as_ref()
            .ok_or_else(|| other("no login code was requested"))?;
        let phone = pending.phone.clone();
        let verified = self
            .client()
            .invoke(&tl::functions::account::VerifyEmail {
                purpose: login_setup(pending),
                verification: tl::types::EmailVerificationCode {
                    code: code.to_owned(),
                }
                .into(),
            })
            .await
            .map_err(map_err)?;
        match verified {
            tl::enums::account::EmailVerified::Login(login) => {
                *guard = Some(pending_code(phone, login.sent_code)?);
                Ok(())
            }
            tl::enums::account::EmailVerified::Verified(_) => {
                Err(other("Telegram did not send the login code"))
            }
        }
    }

    async fn sign_in(&self, code: &str) -> TgResult<SignIn> {
        let guard = self.code.lock().await;
        let pending = guard
            .as_ref()
            .ok_or_else(|| other("no login code was requested"))?;
        // an e-mailed code is a verification of the e-mail, not a phone code
        let emailed = pending.info.via == CodeVia::Email;
        let answer = self
            .client()
            .invoke(&tl::functions::auth::SignIn {
                phone_number: pending.phone.clone(),
                phone_code_hash: pending.hash.clone(),
                phone_code: (!emailed).then(|| code.to_owned()),
                email_verification: emailed.then(|| {
                    tl::types::EmailVerificationCode {
                        code: code.to_owned(),
                    }
                    .into()
                }),
            })
            .await
            .map_err(map_err);
        match answer {
            Ok(tl::enums::auth::Authorization::Authorization(_)) => Ok(SignIn::Done),
            Ok(tl::enums::auth::Authorization::SignUpRequired(_)) => {
                Err(other("this phone number has no Telegram account"))
            }
            Err(e) if e.name() == Some("SESSION_PASSWORD_NEEDED") => {
                let t = PasswordToken::new(self.fetch_password_info().await?);
                let hint = t.hint().map(str::to_owned);
                *self.password.lock().await = Some(t);
                Ok(SignIn::PasswordRequired { hint })
            }
            Err(e) => Err(e),
        }
    }

    async fn check_password(&self, password: &str) -> TgResult<()> {
        let token = match self.password.lock().await.take() {
            Some(t) => t,
            // QR login with 2FA: fetch the SRP parameters now
            None => PasswordToken::new(self.fetch_password_info().await?),
        };
        match self.client().check_password(token, password).await {
            Ok(_) => Ok(()),
            Err(SignInError::InvalidPassword(t)) => {
                *self.password.lock().await = Some(t);
                Err(TgError::rpc(400, "PASSWORD_HASH_INVALID", None))
            }
            Err(SignInError::Other(e)) => Err(map_err(e)),
            Err(e) => Err(TgError::Other(e.to_string())),
        }
    }

    async fn log_out(&self) -> TgResult<()> {
        // from here on nothing is stored and no upload sender is made, whatever the outcome
        self.session.retire();
        self.peers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        // the upload senders' key dies with the sign-out: they must not linger on it
        self.stop_upload_lanes();
        // bounded: shutdown waits for the sign-out, and a server may never answer
        let r = match tokio::time::timeout(LOG_OUT_DEADLINE, self.client().sign_out()).await {
            Ok(answer) => answer.map_err(map_err).map(|_| ()),
            Err(_) => Err(TgError::Io("no answer to the sign-out in time".into())),
        };
        // after the request, which still needs the home DC and its key. The local session goes even
        // when the server could not be told (offline): a session that kept the key could be stored
        // again at shutdown.
        self.session.wipe();
        *self.code.lock().await = None;
        *self.password.lock().await = None;
        r
    }

    async fn account(&self) -> TgResult<(String, String)> {
        let users = self
            .client()
            .invoke(&tl::functions::users::GetUsers {
                id: vec![tl::enums::InputUser::UserSelf],
            })
            .await
            .map_err(map_err)?;
        let Some(tl::enums::User::User(user)) = users.into_iter().next() else {
            return Err(TgError::Other("Telegram named no account".into()));
        };
        let name = [user.first_name, user.last_name]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" ");
        Ok((name, user.phone.unwrap_or_default()))
    }

    async fn is_premium(&self) -> TgResult<bool> {
        let users = self
            .client()
            .invoke(&tl::functions::users::GetUsers {
                id: vec![tl::enums::InputUser::UserSelf],
            })
            .await
            .map_err(map_err)?;
        Ok(users
            .into_iter()
            .any(|u| matches!(u, tl::enums::User::User(u) if u.premium)))
    }

    async fn create_channel(&self, title: &str, about: &str) -> TgResult<ChannelInfo> {
        let upd = self
            .client()
            .invoke(&tl::functions::channels::CreateChannel {
                broadcast: true,
                megagroup: false,
                for_import: false,
                forum: false,
                title: title.to_owned(),
                about: about.to_owned(),
                geo_point: None,
                address: None,
                ttl_period: None,
            })
            .await
            .map_err(map_err)?;
        let chats = match upd {
            tl::enums::Updates::Updates(u) => u.chats,
            tl::enums::Updates::Combined(u) => u.chats,
            _ => vec![],
        };
        chats
            .into_iter()
            .find_map(|c| match c {
                tl::enums::Chat::Channel(ch) => Some(ChannelInfo {
                    channel: ChannelRef {
                        id: ch.id,
                        access_hash: ch.access_hash?,
                    },
                    title: ch.title,
                    about: about.to_owned(),
                }),
                _ => None,
            })
            .ok_or_else(|| other("createChannel returned no channel"))
    }

    fn dialog_id(&self, channel: ChannelRef) -> i64 {
        PeerId::channel(channel.id)
            .and_then(|id| id.bot_api_dialog_id())
            .unwrap_or(channel.id)
    }

    async fn owned_channels(&self) -> TgResult<Vec<ChannelInfo>> {
        // Only the dialog list's channel entries are read, and only those we created.
        let mut candidate_dialogs = Vec::new();
        let client = self.client();
        let mut dialogs = client.iter_dialogs();
        while let Some(d) = dialogs.next().await.map_err(map_err)? {
            candidate_dialogs.push(
                if let grammers_client::peer::Peer::Channel(ch) = d.peer()
                    && ch.raw.creator
                    && ch.raw.broadcast
                    && let Some(access_hash) = ch.raw.access_hash
                {
                    Some(ChannelRef {
                        id: ch.raw.id,
                        access_hash,
                    })
                } else {
                    None
                },
            );
        }
        let mine = collect_owned_channels(candidate_dialogs);
        let mut out = Vec::new();
        for c in mine {
            let full = self
                .client()
                .invoke(&tl::functions::channels::GetFullChannel {
                    channel: input_channel(c),
                })
                .await
                .map_err(map_err)?;
            let tl::enums::messages::ChatFull::Full(full) = full;
            let about = match full.full_chat {
                tl::enums::ChatFull::ChannelFull(f) => f.about,
                _ => String::new(),
            };
            let title = full
                .chats
                .iter()
                .find_map(|ch| match ch {
                    tl::enums::Chat::Channel(ch) if ch.id == c.id => Some(ch.title.clone()),
                    _ => None,
                })
                .unwrap_or_default();
            out.push(ChannelInfo {
                channel: c,
                title,
                about,
            });
        }
        Ok(out)
    }

    async fn list_dialogs(&self) -> TgResult<Vec<DialogInfo>> {
        let deadline = tokio::time::Instant::now() + LISTING_DEADLINE;
        let mut out = Vec::new();
        let client = self.client();
        let mut dialogs = client.iter_dialogs();
        for _ in 0..2000 {
            let next = match tokio::time::timeout_at(deadline, dialogs.next()).await {
                Ok(next) => next.map_err(map_err)?,
                Err(_) if out.is_empty() => return Err(listing_too_slow()),
                // the dialogs read so far are kept; the list says where it stopped
                Err(_) => {
                    tracing::warn!("listing dialogs: stopped at the deadline");
                    break;
                }
            };
            let Some(dialog) = next else {
                break;
            };
            let kind = match dialog.peer() {
                grammers_client::peer::Peer::User(user) if user.is_self() => {
                    DialogKind::SavedMessages
                }
                grammers_client::peer::Peer::User(_) => continue,
                grammers_client::peer::Peer::Group(_) => DialogKind::Group,
                grammers_client::peer::Peer::Channel(_) => DialogKind::Channel,
                grammers_client::peer::Peer::Community(_) => continue,
            };
            let Some(id) = dialog.peer_id().bot_api_dialog_id() else {
                continue;
            };
            let channel = match dialog.peer() {
                grammers_client::peer::Peer::Channel(channel) => {
                    channel.raw.access_hash.map(|access_hash| ChannelRef {
                        id: channel.raw.id,
                        access_hash,
                    })
                }
                _ => None,
            };
            out.push(DialogInfo {
                id,
                title: dialog.peer().name().unwrap_or_default().to_owned(),
                kind,
                channel,
            });
        }
        Ok(out)
    }

    async fn list_documents(&self, dialog: i64, limit: usize) -> TgResult<ChatListing> {
        self.listing_after(dialog, limit, 0, Wanted::default())
            .await
    }

    async fn list_new_documents(&self, dialog: i64, after: i32) -> TgResult<ChatListing> {
        self.listing_after(dialog, usize::MAX, after, Wanted::default())
            .await
    }

    async fn list_wanted_documents(
        &self,
        dialog: i64,
        after: i32,
        limit: usize,
        wanted: Wanted,
    ) -> TgResult<ChatListing> {
        let limit = if after == 0 { limit } else { usize::MAX };
        self.listing_after(dialog, limit, after, wanted).await
    }

    async fn delete_channel(&self, channel: ChannelRef) -> TgResult<()> {
        self.client()
            .invoke(&tl::functions::channels::DeleteChannel {
                channel: input_channel(channel),
            })
            .await
            .map_err(map_err)?;
        Ok(())
    }

    async fn set_about(&self, channel: ChannelRef, about: &str) -> TgResult<()> {
        self.client()
            .invoke(&tl::functions::messages::EditChatAbout {
                peer: input_peer(channel),
                about: about.to_owned(),
            })
            .await
            .map_err(map_err)?;
        Ok(())
    }

    async fn forward_document(
        &self,
        from: ChannelRef,
        message: i32,
        to: ChannelRef,
        random_id: i64,
    ) -> TgResult<Option<i32>> {
        let updates = self
            .client()
            .invoke(&tl::functions::messages::ForwardMessages {
                silent: true,
                background: false,
                with_my_score: false,
                drop_author: true,
                drop_media_captions: false,
                noforwards: false,
                allow_paid_floodskip: false,
                from_ephemeral: false,
                from_peer: input_peer(from),
                id: vec![message],
                random_id: vec![random_id],
                to_peer: input_peer(to),
                top_msg_id: None,
                reply_to: None,
                schedule_date: None,
                schedule_repeat_period: None,
                send_as: None,
                quick_reply_shortcut: None,
                effect: None,
                video_timestamp: None,
                allow_paid_stars: None,
                suggested_post: None,
            })
            .await
            .map_err(map_err)?;
        let updates = match updates {
            tl::enums::Updates::Updates(u) => u.updates,
            tl::enums::Updates::Combined(u) => u.updates,
            _ => vec![],
        };
        Ok(updates.into_iter().find_map(|update| match update {
            tl::enums::Update::MessageId(sent) if sent.random_id == random_id => Some(sent.id),
            _ => None,
        }))
    }

    async fn edit_title(&self, channel: ChannelRef, title: &str) -> TgResult<()> {
        self.client()
            .invoke(&tl::functions::channels::EditTitle {
                channel: input_channel(channel),
                title: title.to_owned(),
            })
            .await
            .map_err(map_err)?;
        Ok(())
    }

    async fn save_file_part(
        &self,
        file_id: i64,
        part: u32,
        total_parts: u32,
        big: bool,
        bytes: Vec<u8>,
    ) -> TgResult<()> {
        self.save_file_part_shared(file_id, part, total_parts, big, Arc::new(bytes))
            .await
    }

    async fn save_file_part_shared(
        &self,
        file_id: i64,
        part: u32,
        total_parts: u32,
        big: bool,
        bytes: Arc<Vec<u8>>,
    ) -> TgResult<()> {
        // A throttled or failing upload sender is parked, concurrency is cut, and this chunk is
        // retried on the next free connection. The main connection's errors reach the caller.
        let ok = loop {
            let pace = self.upload_control.pace(bytes.len(), crate::lanes::now());
            tokio::time::sleep(pace).await;
            // A flood wait pauses every connection: until it is over nothing is sent, and the
            // caller gets the wait that remains.
            if let Some(wait) = self.lanes.pause_error(crate::lanes::now()) {
                return Err(wait);
            }
            if self.resend_tracker.note_attempt(file_id, part) {
                self.resent_upload_copies.fetch_add(1, Ordering::Relaxed);
            }
            let (planned, probe) = self
                .lanes
                .pick_for_upload(part, &self.lane_progress, bytes.len())
                .await;
            let _probe = probe;
            let (lane, client) = self.upload_client(planned);
            // after the wait for a connection: queue time is not transfer time
            let started = crate::lanes::now();
            let chunk = UploadChunk {
                file_id,
                part,
                total_parts,
                big,
            };
            let first = self.upload_chunk_on_lane(lane, client, chunk, bytes.clone());
            let attempt = if let Some(delay) =
                crate::lanes::slow_lane_hedge_delay(&self.lane_progress, lane)
            {
                crate::lanes::first_success_with_optional_hedge(
                    first,
                    delay,
                    |(_, error, _)| crate::lanes::flood_wait(error).is_some(),
                    || {
                        let other = self.lanes.pick_other(
                            chunk.part,
                            crate::lanes::now(),
                            &self.lane_progress,
                            bytes.len(),
                            lane,
                        )?;
                        let (other, client) = self.upload_client(other);
                        if other == lane {
                            return None;
                        }
                        let hedge_slot = self.hedge_slots.clone().try_acquire_owned().ok()?;
                        let request_slot = self.upload_slots.clone().try_acquire_owned().ok()?;
                        let bytes = bytes.clone();
                        Some(async move {
                            let (_hedge_slot, _request_slot) = (hedge_slot, request_slot);
                            if self.resend_tracker.note_attempt(chunk.file_id, chunk.part) {
                                self.resent_upload_copies.fetch_add(1, Ordering::Relaxed);
                            }
                            self.upload_chunk_on_lane(other, client, chunk, bytes).await
                        })
                    },
                )
                .await
            } else {
                first
                    .await
                    .map(|value| (value, Vec::new()))
                    .map_err(|error| vec![error])
            };
            match attempt {
                Ok(((_, ok, _), failures)) => {
                    for (failed_lane, error, stalled) in failures {
                        self.report_failed_chunk(failed_lane, &error, stalled);
                    }
                    if ok && self.resend_tracker.note_success(file_id, part) {
                        self.note_upload_success(bytes.len(), started);
                    }
                    break ok;
                }
                Err(failures) => {
                    let flood = failures
                        .iter()
                        .find(|(_, error, _)| crate::lanes::flood_wait(error).is_some())
                        .map(|(lane, error, _)| (*lane, error.clone()));
                    let mut terminal = None;
                    let mut rebuild_error = None;
                    for (failed_lane, error, stalled) in failures {
                        let rebuild = crate::lanes::rebuilds_upload_connection(failed_lane, &error);
                        if let Some(return_error) =
                            self.report_failed_chunk(failed_lane, &error, stalled)
                        {
                            if rebuild {
                                rebuild_error.get_or_insert_with(|| return_error.clone());
                            }
                            terminal.get_or_insert(return_error);
                        }
                    }
                    if let Some(error) = upload_error_to_return(rebuild_error, terminal, flood) {
                        return Err(error);
                    }
                }
            }
        };
        ok.then_some(())
            .ok_or_else(|| other(crate::error::REFUSED_PART))
    }

    async fn send_document(&self, up: DocumentUpload<'_>) -> TgResult<Message> {
        let file = if up.big {
            tl::types::InputFileBig {
                id: up.file_id,
                parts: up.total_parts as i32,
                name: up.name.to_owned(),
            }
            .into()
        } else {
            tl::types::InputFile {
                id: up.file_id,
                parts: up.total_parts as i32,
                name: up.name.to_owned(),
                md5_checksum: String::new(),
            }
            .into()
        };
        let media = tl::types::InputMediaUploadedDocument {
            nosound_video: false,
            force_file: true,
            spoiler: false,
            file,
            thumb: None,
            mime_type: "application/octet-stream".to_owned(),
            attributes: vec![
                tl::types::DocumentAttributeFilename {
                    file_name: up.name.to_owned(),
                }
                .into(),
            ],
            stickers: None,
            video_cover: None,
            video_timestamp: None,
            ttl_seconds: None,
        };
        let updates = self
            .client()
            .invoke(&tl::functions::messages::SendMedia {
                silent: false,
                background: false,
                clear_draft: false,
                noforwards: false,
                update_stickersets_order: false,
                invert_media: false,
                allow_paid_floodskip: false,
                peer: input_peer(up.channel),
                reply_to: None,
                media: media.into(),
                message: up.caption.to_owned(),
                random_id: up.random_id,
                reply_markup: None,
                entities: None,
                schedule_date: None,
                schedule_repeat_period: None,
                send_as: None,
                quick_reply_shortcut: None,
                effect: None,
                allow_paid_stars: None,
                suggested_post: None,
            })
            .await
            .map_err(map_err)?;
        let updates = updates_list(updates);
        let sent = sent_message_id(&updates, up.random_id);
        let candidates = updates.into_iter().filter_map(|u| match u {
            tl::enums::Update::NewChannelMessage(m) => message_from(m.message),
            _ => None,
        });
        // An answer that names no message of ours (or names another one) counts as lost: the
        // publication is sent again with the same random_id and found by RANDOM_ID_DUPLICATE.
        let message = pick_sent_message(sent, up.caption, candidates)
            .ok_or_else(|| TgError::Io("sendMedia answer named no message of ours".into()))?;
        self.resend_tracker.clear_file(up.file_id);
        Ok(message)
    }

    async fn send_text(&self, channel: ChannelRef, text: &str) -> TgResult<Message> {
        let mut rid = [0u8; 8];
        getrandom::fill(&mut rid).map_err(|e| TgError::Other(e.to_string()))?;
        let updates = self
            .client()
            .invoke(&tl::functions::messages::SendMessage {
                no_webpage: true,
                silent: true,
                background: false,
                clear_draft: false,
                noforwards: false,
                update_stickersets_order: false,
                invert_media: false,
                allow_paid_floodskip: false,
                peer: input_peer(channel),
                reply_to: None,
                message: text.to_owned(),
                random_id: i64::from_le_bytes(rid),
                reply_markup: None,
                entities: None,
                schedule_date: None,
                schedule_repeat_period: None,
                send_as: None,
                quick_reply_shortcut: None,
                effect: None,
                allow_paid_stars: None,
                suggested_post: None,
                rich_message: None,
            })
            .await
            .map_err(map_err)?;
        updates_list(updates)
            .into_iter()
            .find_map(|u| match u {
                tl::enums::Update::NewChannelMessage(m) => message_from(m.message),
                _ => None,
            })
            .ok_or_else(|| other("sendMessage returned no message"))
    }

    async fn get_message(&self, channel: ChannelRef, id: i32) -> TgResult<Option<Message>> {
        let r = self
            .client()
            .invoke(&tl::functions::channels::GetMessages {
                channel: input_channel(channel),
                id: vec![tl::types::InputMessageId { id }.into()],
            })
            .await
            .map_err(map_err)?;
        Ok(messages_of(r).into_iter().find_map(message_from))
    }

    async fn get_messages(&self, channel: ChannelRef, ids: &[i32]) -> TgResult<Vec<Message>> {
        let r = self
            .client()
            .invoke(&tl::functions::channels::GetMessages {
                channel: input_channel(channel),
                id: ids
                    .iter()
                    .map(|&id| tl::types::InputMessageId { id }.into())
                    .collect(),
            })
            .await
            .map_err(map_err)?;
        Ok(messages_of(r)
            .into_iter()
            .filter_map(message_from)
            .collect())
    }

    async fn get_dialog_message(&self, dialog: i64, id: i32) -> TgResult<Option<Message>> {
        let deadline = tokio::time::Instant::now() + LISTING_DEADLINE;
        let peer = self.dialog_peer(dialog, deadline).await?;
        let client = self.client();
        let messages = client
            .get_messages_by_id(peer, &[id])
            .await
            .map_err(map_err)?;
        Ok(messages
            .into_iter()
            .next()
            .flatten()
            .and_then(|message| message_from(message.raw)))
    }

    async fn find_document_by_marker(
        &self,
        channel: ChannelRef,
        marker: &str,
    ) -> TgResult<Vec<Message>> {
        let r = self
            .client()
            .invoke(&tl::functions::messages::Search {
                peer: input_peer(channel),
                q: marker.to_owned(),
                from_id: None,
                saved_peer_id: None,
                saved_reaction: None,
                top_msg_id: None,
                filter: tl::types::InputMessagesFilterDocument {}.into(),
                min_date: 0,
                max_date: 0,
                offset_id: 0,
                add_offset: 0,
                limit: 20,
                max_id: 0,
                min_id: 0,
                hash: 0,
            })
            .await
            .map_err(map_err)?;
        Ok(messages_of(r)
            .into_iter()
            .filter_map(message_from)
            .filter(|message| {
                message.doc.is_some()
                    && message
                        .text
                        .split_ascii_whitespace()
                        .any(|word| word == marker)
            })
            .collect())
    }

    async fn history_after(&self, channel: ChannelRef, after: i32) -> TgResult<Vec<Message>> {
        let mut found = Vec::new();
        // pages go newest to oldest; 0 starts at the newest
        let mut offset_id = 0;
        loop {
            let r = self
                .client()
                .invoke(&tl::functions::messages::GetHistory {
                    peer: input_peer(channel),
                    offset_id,
                    offset_date: 0,
                    add_offset: 0,
                    limit: 100,
                    max_id: 0,
                    min_id: after,
                    hash: 0,
                })
                .await
                .map_err(map_err)?;
            let page = messages_of(r);
            let oldest = page
                .iter()
                .map(|message| match message {
                    tl::enums::Message::Empty(m) => m.id,
                    tl::enums::Message::Message(m) => m.id,
                    tl::enums::Message::Service(m) => m.id,
                })
                .min();
            found.extend(page.into_iter().filter_map(message_from));
            match oldest {
                Some(id) if id > after + 1 && (offset_id == 0 || id < offset_id) => offset_id = id,
                _ => break,
            }
        }
        found.sort_by_key(|message| message.id);
        Ok(found)
    }

    async fn delete_messages(&self, channel: ChannelRef, ids: &[i32]) -> TgResult<()> {
        self.client()
            .invoke(&tl::functions::channels::DeleteMessages {
                channel: input_channel(channel),
                id: ids.to_vec(),
            })
            .await
            .map_err(map_err)?;
        Ok(())
    }

    async fn pin_message(&self, channel: ChannelRef, id: i32) -> TgResult<()> {
        self.client()
            .invoke(&tl::functions::messages::UpdatePinnedMessage {
                silent: true,
                unpin: false,
                pm_oneside: false,
                peer: input_peer(channel),
                id,
            })
            .await
            .map_err(map_err)?;
        Ok(())
    }

    async fn pinned_messages(&self, channel: ChannelRef) -> TgResult<Vec<Message>> {
        collect_pinned_pages(PINNED_SEARCH_LIMIT as usize, |offset_id| async move {
            let r = self
                .client()
                .invoke(&tl::functions::messages::Search {
                    peer: input_peer(channel),
                    q: String::new(),
                    from_id: None,
                    saved_peer_id: None,
                    saved_reaction: None,
                    top_msg_id: None,
                    filter: tl::types::InputMessagesFilterPinned {}.into(),
                    min_date: 0,
                    max_date: 0,
                    offset_id,
                    add_offset: 0,
                    limit: PINNED_SEARCH_LIMIT,
                    max_id: 0,
                    min_id: 0,
                    hash: 0,
                })
                .await
                .map_err(map_err)?;
            Ok(messages_of(r)
                .into_iter()
                .filter_map(message_from)
                .collect())
        })
        .await
    }

    async fn import_authorization(&self, dc: i32) -> TgResult<()> {
        // the same export/import grammers does for its own downloads on AUTH_KEY_UNREGISTERED
        // one connection for both calls, so the export and the import reach the same pool
        let client = self.client();
        let tl::enums::auth::ExportedAuthorization::Authorization(exported) = client
            .invoke(&tl::functions::auth::ExportAuthorization { dc_id: dc })
            .await
            .map_err(map_err)?;
        client
            .invoke_in_dc(
                dc,
                &tl::functions::auth::ImportAuthorization {
                    id: exported.id,
                    bytes: exported.bytes,
                },
            )
            .await
            .map_err(map_err)?;
        Ok(())
    }

    async fn get_file(
        &self,
        doc: &DocRef,
        dc: Option<i32>,
        offset: u64,
        limit: u32,
    ) -> TgResult<Vec<u8>> {
        let mut output = vec![0; limit as usize];
        let copied = self
            .get_file_into(doc, dc, offset, limit, 0, &mut output)
            .await?;
        output.truncate(copied);
        Ok(output)
    }

    async fn get_file_into(
        &self,
        doc: &DocRef,
        dc: Option<i32>,
        offset: u64,
        limit: u32,
        skip: usize,
        output: &mut [u8],
    ) -> TgResult<usize> {
        let req = tl::functions::upload::GetFile {
            precise: false,
            cdn_supported: false, // a CDN redirect is only possible when we opt in
            location: file_location(doc),
            offset: offset as i64,
            limit: limit as i32,
        };
        match self
            .client()
            .invoke_in_dc(dc.unwrap_or(doc.dc), &req)
            .await
            .map_err(map_err)?
        {
            tl::enums::upload::File::File(f) => {
                let start = skip.min(f.bytes.len());
                let copied = output.len().min(f.bytes.len() - start);
                output[..copied].copy_from_slice(&f.bytes[start..start + copied]);
                Ok(copied)
            }
            tl::enums::upload::File::CdnRedirect(_) => Err(other("unexpected CDN redirect")),
        }
    }
}

impl GrammersTransport {
    async fn fetch_password_info(&self) -> TgResult<tl::types::account::Password> {
        let tl::enums::account::Password::Password(p) = self
            .client()
            .invoke(&tl::functions::account::GetPassword {})
            .await
            .map_err(map_err)?;
        Ok(p)
    }

    pub fn api_id(&self) -> i32 {
        self.api_id
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::MemorySecretStore;

    mod proxy;

    #[test]
    fn an_emailed_code_and_a_required_email_are_told_apart() {
        let sent = |r#type| tl::types::auth::SentCode {
            r#type,
            phone_code_hash: "hash".into(),
            next_type: None,
            timeout: None,
        };
        let emailed = tl::types::auth::SentCodeTypeEmailCode {
            apple_signin_allowed: false,
            google_signin_allowed: false,
            email_pattern: "a***@b.example".into(),
            length: 6,
            reset_available_period: None,
            reset_pending_date: None,
        };
        let required = tl::types::auth::SentCodeTypeSetUpEmailRequired {
            apple_signin_allowed: false,
            google_signin_allowed: false,
        };
        assert_eq!(code_info(&sent(emailed.into())).via, CodeVia::Email);
        assert_eq!(code_info(&sent(required.into())).via, CodeVia::EmailSetup);
    }

    #[test]
    fn a_sent_code_says_how_it_came_and_what_comes_next() {
        let sent = tl::types::auth::SentCode {
            r#type: tl::types::auth::SentCodeTypeApp { length: 5 }.into(),
            phone_code_hash: "hash".into(),
            next_type: Some(tl::enums::auth::CodeType::Call),
            timeout: Some(90),
        };
        assert_eq!(
            code_info(&sent),
            CodeInfo {
                via: CodeVia::App,
                next: Some(CodeVia::Call),
                wait_secs: 90,
            }
        );
    }

    #[test]
    fn secondary_flood_wait_does_not_hide_terminal_or_rebuild_errors() {
        let flood = TgError::rpc(420, "FLOOD_WAIT", Some(30));
        let terminal = TgError::Io("main lane failed".into());
        let rebuild = TgError::Io("upload connection 2 lost its authorization".into());

        assert_eq!(
            upload_error_to_return(None, Some(terminal.clone()), Some((2, flood.clone()))),
            Some(terminal)
        );
        assert_eq!(
            upload_error_to_return(
                Some(rebuild.clone()),
                Some(TgError::Other("other lane failed".into())),
                Some((3, flood.clone()))
            ),
            Some(rebuild)
        );
        assert_eq!(
            upload_error_to_return(None, None, Some((3, flood.clone()))),
            None
        );
        assert_eq!(
            upload_error_to_return(None, None, Some((0, flood.clone()))),
            Some(flood)
        );
    }

    #[test]
    fn the_resend_tracker_counts_repeated_attempts_but_confirms_bytes_once() {
        let tracker = UploadResendTracker::default();

        assert!(!tracker.note_attempt(7, 3));
        assert!(tracker.note_attempt(7, 3));
        assert!(tracker.note_success(7, 3));
        assert!(!tracker.note_success(7, 3));
        tracker.clear_file(7);
        assert!(!tracker.note_attempt(7, 3));
        assert!(tracker.note_success(7, 3));
    }

    fn soon() -> tokio::time::Instant {
        tokio::time::Instant::now() + LISTING_DEADLINE
    }

    #[tokio::test]
    async fn document_discovery_paginates_past_two_thousand_messages() {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let recorded = requests.clone();
        let walk = collect_document_pages(2001, 2000, soon(), move |offset, page_size| {
            recorded.lock().unwrap().push(offset);
            let page = if offset == 0 {
                (1..=page_size)
                    .map(|message_id| ChatDocument {
                        message_id: message_id as i32,
                        name: format!("doc-{message_id}"),
                        size: 1,
                        mime_type: None,
                        telefs_owned: false,
                    })
                    .collect()
            } else {
                vec![ChatDocument {
                    message_id: 0,
                    name: "doc-2001".into(),
                    size: 1,
                    mime_type: None,
                    telefs_owned: false,
                }]
            };
            let count = page.len();
            let last_id = if offset == 0 { Some(1) } else { Some(0) };
            async move { Ok((page, count, last_id)) }
        })
        .await
        .unwrap();

        assert_eq!(walk.documents.len(), 2001);
        assert_eq!(*requests.lock().unwrap(), vec![0, 1]);
    }

    fn doc(id: i32) -> ChatDocument {
        ChatDocument {
            message_id: id,
            name: format!("doc-{id}"),
            size: 1,
            mime_type: None,
            telefs_owned: false,
        }
    }

    #[tokio::test]
    async fn a_short_page_does_not_end_the_listing() {
        // Telegram may answer a filtered search with fewer messages than asked for while older
        // ones remain; only an empty page means the history is over.
        let requests = Arc::new(Mutex::new(Vec::new()));
        let recorded = requests.clone();
        let walk = collect_document_pages(2000, 100, soon(), move |offset, _| {
            recorded.lock().unwrap().push(offset);
            let page = match offset {
                0 => (vec![doc(30), doc(20)], 2, Some(20)),
                20 => (vec![doc(10)], 1, Some(10)),
                _ => (Vec::new(), 0, None),
            };
            async move { Ok(page) }
        })
        .await
        .unwrap();

        let ids: Vec<i32> = walk.documents.iter().map(|d| d.message_id).collect();
        assert_eq!(ids, vec![30, 20, 10]);
        assert_eq!(*requests.lock().unwrap(), vec![0, 20, 10]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_page_that_never_answers_ends_the_listing_at_its_deadline() {
        // a page request still pending at the deadline is cut there; the documents already
        // found are kept and the walk reports that it stopped early
        let started = tokio::time::Instant::now();
        let walk = tokio::time::timeout(LISTING_DEADLINE * 2, async {
            collect_document_pages(2000, 100, soon(), |offset, _| async move {
                if offset == 0 {
                    Ok((vec![doc(5)], 1, Some(5)))
                } else {
                    std::future::pending::<TgResult<DocumentPage>>().await
                }
            })
            .await
        })
        .await
        .expect("the listing must not wait past its deadline")
        .unwrap();

        assert_eq!(walk.documents.len(), 1);
        assert!(walk.cut.is_some(), "the walk must say it stopped early");
        assert!(started.elapsed() <= LISTING_DEADLINE + std::time::Duration::from_secs(1));
    }

    #[tokio::test(start_paused = true)]
    async fn a_flood_wait_pauses_the_listing_instead_of_failing_it() {
        let calls = Arc::new(Mutex::new(0));
        let counted = calls.clone();
        let started = tokio::time::Instant::now();
        let walk = collect_document_pages(2000, 100, soon(), move |offset, _| {
            let mut calls = counted.lock().unwrap();
            *calls += 1;
            let answer = match (*calls, offset) {
                (1, _) => Err(TgError::rpc(420, "FLOOD_WAIT", Some(90))),
                (_, 0) => Ok((vec![doc(5)], 1, Some(5))),
                _ => Ok((Vec::new(), 0, None)),
            };
            async move { answer }
        })
        .await
        .unwrap();

        assert_eq!(walk.documents.len(), 1);
        assert!(walk.cut.is_none());
        assert!(started.elapsed() >= std::time::Duration::from_secs(90));
    }

    /// A history too long for one deadline is listed over several calls, each going on where
    /// the one before stopped.
    #[tokio::test(start_paused = true)]
    async fn a_listing_cut_by_the_deadline_goes_on_from_there_next_time() {
        // two filters of 500 files, ids newest first; Telegram asks for a ten-minute wait after
        // every third page
        let asked = std::sync::Mutex::new(Vec::new());
        let fetch = |filter: usize, offset: i32, size: usize| {
            let calls = {
                let mut asked = asked.lock().unwrap();
                asked.push((filter, offset));
                asked.len()
            };
            async move {
                if calls % 3 == 0 {
                    return Err(TgError::Rpc {
                        code: 420,
                        name: "FLOOD_WAIT".into(),
                        value: Some(600),
                    });
                }
                let top = if offset == 0 {
                    500
                } else {
                    (offset - 1) % 1000
                };
                let base = filter as i32 * 1000;
                let ids: Vec<i32> = (1..=top).rev().take(size).map(|i| base + i).collect();
                let documents = ids
                    .iter()
                    .map(|&id| ChatDocument {
                        message_id: id,
                        name: format!("{id}"),
                        size: 1,
                        mime_type: None,
                        telefs_owned: false,
                    })
                    .collect();
                Ok((documents, ids.len(), ids.last().copied()))
            }
        };
        let mut progress = ListingProgress::default();
        let mut listing = ChatListing {
            documents: Vec::new(),
            truncated: true,
        };
        for _ in 0..12 {
            let deadline = tokio::time::Instant::now() + LISTING_DEADLINE;
            listing = resume_listing(&mut progress, usize::MAX, 100, 2, deadline, &fetch)
                .await
                .unwrap();
            if !listing.truncated {
                break;
            }
        }
        assert!(!listing.truncated, "the history was never listed whole");
        assert_eq!(listing.documents.len(), 1000);
        let asked = asked.into_inner().unwrap();
        let answered: Vec<_> = asked
            .iter()
            .enumerate()
            .filter(|(i, _)| (i + 1) % 3 != 0)
            .map(|(_, a)| a)
            .collect();
        let mut distinct = answered.clone();
        distinct.sort_unstable();
        distinct.dedup();
        assert_eq!(distinct.len(), answered.len(), "a page was fetched twice");
    }

    #[tokio::test(start_paused = true)]
    async fn the_flood_waits_of_a_whole_listing_share_one_deadline() {
        // Every page floods once for 100 s before it answers. A budget per page would sit these
        // out for ever; one deadline for the listing stops it and keeps what was found.
        let flooded = Arc::new(Mutex::new(std::collections::HashSet::new()));
        let started = tokio::time::Instant::now();
        let listing = collect_listing(
            2000,
            1,
            1,
            started + LISTING_DEADLINE,
            move |_, offset, _| {
                let first_try = flooded.lock().unwrap().insert(offset);
                let answer = if first_try {
                    Err(TgError::rpc(420, "FLOOD_WAIT", Some(100)))
                } else {
                    let id = if offset == 0 { 1_000 } else { offset - 1 };
                    Ok((vec![doc(id)], 1, Some(id)))
                };
                async move { answer }
            },
        )
        .await
        .unwrap();

        assert!(listing.truncated);
        assert!(!listing.documents.is_empty());
        assert!(started.elapsed() <= LISTING_DEADLINE);
        let ids: Vec<i32> = listing.documents.iter().map(|d| d.message_id).collect();
        assert!(ids.windows(2).all(|pair| pair[0] > pair[1]), "{ids:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_listing_that_only_ever_floods_reports_the_flood() {
        let started = tokio::time::Instant::now();
        let error = collect_listing(2000, 1, 6, started + LISTING_DEADLINE, |_, _, _| async {
            Err(TgError::rpc(420, "FLOOD_WAIT", Some(90)))
        })
        .await
        .unwrap_err();
        assert_eq!(error, TgError::rpc(420, "FLOOD_WAIT", Some(90)));
        assert!(started.elapsed() <= LISTING_DEADLINE);
    }

    #[tokio::test]
    async fn videos_audio_and_documents_are_merged_newest_first_once_each() {
        // Each Telegram filter finds its own kind of file; one message may match two filters.
        let listing = collect_listing(2000, 100, 3, soon(), |filter, offset, _| {
            let page = match (filter, offset) {
                (0, 0) => (vec![doc(50), doc(10)], 2, Some(10)),
                (1, 0) => (vec![doc(40), doc(10)], 2, Some(10)),
                (2, 0) => (vec![doc(30)], 1, Some(30)),
                _ => (Vec::new(), 0, None),
            };
            async move { Ok(page) }
        })
        .await
        .unwrap();

        let ids: Vec<i32> = listing.documents.iter().map(|d| d.message_id).collect();
        assert_eq!(ids, vec![50, 40, 30, 10]);
        assert!(!listing.truncated);
    }

    #[test]
    fn a_channel_without_access_data_is_an_answer_not_a_panic() {
        assert_eq!(with_access(Some(7)).unwrap(), 7);
        assert_eq!(with_access::<i32>(None).unwrap_err(), no_access());
    }

    #[tokio::test]
    async fn pinned_message_search_reads_past_the_first_page() {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let recorded = requests.clone();
        let messages = collect_pinned_pages(20, move |offset| {
            recorded.lock().unwrap().push(offset);
            let page = if offset == 0 {
                (2..=21)
                    .rev()
                    .map(|id| Message {
                        id,
                        text: String::new(),
                        doc: None,
                    })
                    .collect()
            } else {
                vec![Message {
                    id: 1,
                    text: String::new(),
                    doc: None,
                }]
            };
            async move { Ok(page) }
        })
        .await
        .unwrap();

        assert_eq!(messages.len(), 21, "the head may follow the first page");
        assert_eq!(*requests.lock().unwrap(), vec![0, 2]);
    }

    #[test]
    fn owned_channel_discovery_includes_dialogs_after_the_first_five_hundred() {
        let dialogs = std::iter::repeat_n(None, 500).chain(std::iter::once(Some(ChannelRef {
            id: 77,
            access_hash: 88,
        })));

        assert_eq!(
            collect_owned_channels(dialogs),
            vec![ChannelRef {
                id: 77,
                access_hash: 88,
            }]
        );
    }

    #[tokio::test]
    async fn session_roundtrips_through_the_secret_store() {
        let store = MemorySecretStore::new();
        assert_eq!(
            MemSession::load(&store).unwrap().home_dc_id().unwrap(),
            SessionData::default().home_dc
        );
        let s = MemSession::default();
        s.set_home_dc_id(4).await.unwrap();
        s.save(&store).unwrap();
        let back = MemSession::load(&store).unwrap();
        assert_eq!(back.home_dc_id().unwrap(), 4);
        store.put(KEY_SESSION, b"{broken").unwrap();
        assert!(matches!(
            MemSession::load(&store),
            Err(SecretError::Format(_))
        ));
    }

    #[test]
    fn a_qr_import_sets_the_home_dc_even_for_accounts_without_a_photo() {
        let success = tl::enums::auth::LoginToken::Success(tl::types::auth::LoginTokenSuccess {
            authorization: tl::enums::auth::Authorization::Authorization(
                tl::types::auth::Authorization {
                    setup_password_required: false,
                    otherwise_relogin_days: None,
                    tmp_sessions: None,
                    future_auth_token: None,
                    user: tl::enums::User::Empty(tl::types::UserEmpty { id: 1 }), // no profile photo at all
                },
            ),
        });
        assert_eq!(
            import_result(4, success),
            LoginToken::Success { dc: Some(4) }
        );
        let again = tl::enums::auth::LoginToken::MigrateTo(tl::types::auth::LoginTokenMigrateTo {
            dc_id: 5,
            token: vec![1],
        });
        assert_eq!(
            import_result(4, again),
            LoginToken::MigrateTo {
                dc: 5,
                token: vec![1]
            }
        );
    }

    #[tokio::test]
    async fn a_qr_password_challenge_after_migration_stays_on_the_migrated_dc() {
        // importLoginToken on DC 4 answers SESSION_PASSWORD_NEEDED: the pending login lives
        // there, so account.getPassword / checkPassword (default-DC calls) must go to DC 4
        let s = MemSession::default();
        let before = s.home_dc_id().unwrap();
        assert_ne!(before, 4);
        let r = settle_import(
            &s,
            4,
            Err(TgError::rpc(401, "SESSION_PASSWORD_NEEDED", None)),
        )
        .await;
        assert_eq!(r, Err(TgError::rpc(401, "SESSION_PASSWORD_NEEDED", None)));
        assert_eq!(s.home_dc_id().unwrap(), 4);
        // any other failure leaves the home DC alone
        let s = MemSession::default();
        let r = settle_import(&s, 4, Err(TgError::rpc(400, "AUTH_TOKEN_EXPIRED", None))).await;
        assert!(r.is_err());
        assert_eq!(s.home_dc_id().unwrap(), before);
    }

    fn with_home_key(s: &MemSession, key: u8) {
        let mut d = s.data();
        let home = d.home_dc;
        let option = d.dc_options.get_mut(&home).expect("home DC address");
        option.auth_key = Some([key; 256]);
    }

    fn home_key(s: &MemSession) -> Option<[u8; 256]> {
        let d = s.data();
        d.dc_options.get(&d.home_dc).and_then(|o| o.auth_key)
    }

    #[tokio::test]
    async fn upload_senders_run_on_a_private_copy_of_a_signed_in_session() {
        let main = MemSession::default();
        assert!(
            upload_session(&main).is_none(),
            "no key: an upload sender would create one of its own"
        );
        with_home_key(&main, 7);
        let (copy, key) = upload_session(&main).expect("a signed-in session");
        assert_eq!(key, [7; 256]);
        assert_eq!(home_key(&copy), Some([7; 256]), "the copy reuses the key");
        // a sender writing its session (a new key, new addresses) never reaches the main one
        let mut fresh = copy.dc_option(copy.home_dc_id().unwrap()).unwrap().unwrap();
        fresh.auth_key = Some([9; 256]);
        copy.set_dc_option(&fresh).await.unwrap();
        assert_eq!(home_key(&main), Some([7; 256]));
        assert_eq!(home_key(&copy), Some([9; 256]));
    }

    #[tokio::test]
    async fn upload_senders_are_made_once_signed_in_and_follow_a_new_key() {
        let session = Arc::new(MemSession::default());
        let t = GrammersTransport::start(1, session.clone(), Arc::new(MemorySecretStore::new()));
        let lanes_key = |t: &GrammersTransport| {
            t.uploaders
                .lock()
                .unwrap()
                .as_ref()
                .map(|l| (l.key, l.clients.len()))
        };
        t.upload_client(1);
        assert_eq!(
            lanes_key(&t),
            None,
            "not signed in: chunks use the main client"
        );
        with_home_key(&session, 1);
        t.upload_client(0);
        assert_eq!(lanes_key(&t), None, "the main lane needs no upload sender");
        t.upload_client(2);
        assert_eq!(lanes_key(&t), Some(([1; 256], UPLOAD_SENDERS)));
        with_home_key(&session, 2);
        t.upload_client(3);
        assert_eq!(
            lanes_key(&t),
            Some(([2; 256], UPLOAD_SENDERS)),
            "a new sign-in must not keep senders on the old key"
        );
        assert_eq!(home_key(&session), Some([2; 256]));
        t.disconnect();
        assert_eq!(lanes_key(&t), None, "disconnect stops the upload senders");
    }

    #[tokio::test]
    async fn signing_out_stops_the_upload_senders() {
        let session = Arc::new(MemSession::default());
        with_home_key(&session, 1);
        {
            // no network in tests: the home DC is a closed local port
            let mut d = session.data();
            let home = d.home_dc;
            let option = d.dc_options.get_mut(&home).expect("home DC address");
            option.ipv4 = "127.0.0.1:9".parse().unwrap();
            option.ipv6 = "[::1]:9".parse().unwrap();
        }
        let t = GrammersTransport::start(1, session, Arc::new(MemorySecretStore::new()));
        t.upload_client(1);
        assert!(t.uploaders.lock().unwrap().is_some());
        let _ = tokio::time::timeout(std::time::Duration::from_millis(200), t.log_out()).await;
        assert!(
            t.uploaders.lock().unwrap().is_none(),
            "the upload senders outlived the sign-out"
        );
        t.disconnect();
    }

    #[tokio::test(start_paused = true)]
    async fn a_sign_out_the_server_never_answers_gives_up_and_wipes_the_session() {
        let session = Arc::new(MemSession::default());
        with_home_key(&session, 1);
        let (addr, _connections) = black_hole();
        {
            let mut d = session.data();
            let home = d.home_dc;
            let option = d.dc_options.get_mut(&home).expect("home DC address");
            option.ipv4 = addr;
            option.ipv6 = "[::1]:9".parse().unwrap();
        }
        let t = GrammersTransport::start(1, session.clone(), Arc::new(MemorySecretStore::new()));
        let r = tokio::time::timeout(std::time::Duration::from_secs(600), t.log_out())
            .await
            .expect("a sign-out nobody answers must give up");
        assert!(r.is_err(), "the server never answered");
        assert!(
            upload_session(&session).is_none(),
            "the session kept its key"
        );
        t.disconnect();
    }

    /// What a [`black_hole`] reports about its connections, numbered in the order they opened.
    #[derive(Debug, PartialEq, Eq)]
    enum Connection {
        Opened(usize),
        Closed(usize),
    }

    /// A local listener that takes every connection and never answers one, so a handshake that
    /// reaches it stays stuck for as long as its connection stays open. Reports each connection as
    /// it opens and as it closes.
    fn black_hole() -> (
        std::net::SocketAddrV4,
        tokio::sync::mpsc::UnboundedReceiver<Connection>,
    ) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a local port");
        let std::net::SocketAddr::V4(address) = listener.local_addr().expect("the bound port")
        else {
            unreachable!("the listener is bound to an IPv4 address")
        };
        let (events, reports) = tokio::sync::mpsc::unbounded_channel();
        std::thread::spawn(move || {
            for (number, stream) in listener.incoming().flatten().enumerate() {
                let number = number + 1;
                let _ = events.send(Connection::Opened(number));
                let events = events.clone();
                std::thread::spawn(move || {
                    let mut stream = stream;
                    let mut buf = [0u8; 1024];
                    // nothing is written back; the connection ends when the client drops it
                    while matches!(std::io::Read::read(&mut stream, &mut buf), Ok(n) if n > 0) {}
                    let _ = events.send(Connection::Closed(number));
                });
            }
        });
        (address, reports)
    }

    async fn next_connection_event(
        reports: &mut tokio::sync::mpsc::UnboundedReceiver<Connection>,
    ) -> Connection {
        tokio::time::timeout(std::time::Duration::from_secs(10), reports.recv())
            .await
            .expect("no connection event within 10 s")
            .expect("the listener stopped")
    }

    #[tokio::test]
    async fn a_main_connection_stuck_in_its_handshake_is_replaced_by_a_fresh_pool() {
        let (address, mut reports) = black_hole();
        let session = Arc::new(MemSession::default());
        {
            // no network in tests: the home DC is the local black hole
            let mut d = session.data();
            let home = d.home_dc;
            let option = d.dc_options.get_mut(&home).expect("home DC address");
            option.ipv4 = address;
            option.ipv6 = "[::1]:9".parse().unwrap();
        }
        let t = Arc::new(GrammersTransport::start(
            1,
            session,
            Arc::new(MemorySecretStore::new()),
        ));
        let stuck = {
            let t = t.clone();
            tokio::spawn(async move { t.is_authorized().await })
        };
        assert_eq!(
            next_connection_event(&mut reports).await,
            Connection::Opened(1),
            "the handshake reaches the black hole"
        );

        // Two stall episodes apart: the second one replaces the pool.
        t.main_call_stalled();
        tokio::time::sleep(std::time::Duration::from_secs(11)).await;
        t.main_call_stalled();

        assert_eq!(
            next_connection_event(&mut reports).await,
            Connection::Closed(1),
            "the stuck connection is dropped with its pool"
        );
        let outcome = tokio::time::timeout(std::time::Duration::from_secs(10), stuck)
            .await
            .expect("the stuck request is given up, not left pending")
            .expect("the request task did not panic");
        assert!(
            outcome.is_err(),
            "a request of the replaced pool is not answered by the fresh one"
        );

        // The next request goes through the fresh pool, which opens its own connection.
        let retry = {
            let t = t.clone();
            tokio::spawn(async move { t.is_authorized().await })
        };
        assert_eq!(
            next_connection_event(&mut reports).await,
            Connection::Opened(2),
            "the fresh pool connects for the next request"
        );
        retry.abort();
        t.disconnect();
    }

    #[test]
    fn a_wiped_session_is_never_written_back() {
        let store = MemorySecretStore::new();
        let session = MemSession::default();
        with_home_key(&session, 7);
        session.save(&store).unwrap();
        assert!(store.get(KEY_SESSION).unwrap().is_some());
        session.wipe();
        session.save(&store).unwrap();
        assert_eq!(
            store.get(KEY_SESSION).unwrap(),
            None,
            "a signed-out session was written back to the store"
        );
        assert!(
            upload_session(&session).is_none(),
            "upload senders would sign in with the signed-out key"
        );
    }

    #[test]
    fn a_session_being_signed_out_is_neither_stored_nor_used_by_upload_senders() {
        let store = MemorySecretStore::new();
        let session = MemSession::default();
        with_home_key(&session, 7);
        // the sign-out request is still in flight: it needs the key, but a save must not store it
        session.retire();
        session.save(&store).unwrap();
        assert_eq!(
            store.get(KEY_SESSION).unwrap(),
            None,
            "a session being signed out was stored while its request was in flight"
        );
        assert!(
            upload_session(&session).is_none(),
            "upload senders would sign in while the account is being signed out"
        );
    }

    #[test]
    fn a_sign_in_after_a_sign_out_is_stored_again() {
        let store = MemorySecretStore::new();
        let session = MemSession::default();
        session.wipe();
        session.revive();
        with_home_key(&session, 9);
        session.save(&store).unwrap();
        assert!(
            store.get(KEY_SESSION).unwrap().is_some(),
            "the session of a new sign-in was not stored"
        );
    }

    #[tokio::test]
    async fn a_sign_out_the_server_cannot_hear_still_wipes_the_session() {
        let session = Arc::new(MemSession::default());
        with_home_key(&session, 1);
        {
            // no network in tests: the home DC is a closed local port
            let mut d = session.data();
            let home = d.home_dc;
            let option = d.dc_options.get_mut(&home).expect("home DC address");
            option.ipv4 = "127.0.0.1:9".parse().unwrap();
            option.ipv6 = "[::1]:9".parse().unwrap();
        }
        let store = Arc::new(MemorySecretStore::new());
        let t = GrammersTransport::start(1, session.clone(), store.clone());
        let r = tokio::time::timeout(std::time::Duration::from_secs(10), t.log_out())
            .await
            .expect("a sign-out to a closed port gives up");
        assert!(r.is_err(), "the server was not reached");
        t.save_session().unwrap();
        assert_eq!(
            store.get(KEY_SESSION).unwrap(),
            None,
            "the key of a sign-out the server did not hear was stored"
        );
        assert!(upload_session(&session).is_none());
        t.disconnect();
    }

    #[test]
    fn rpc_errors_keep_name_and_value() {
        let e = map_err(InvocationError::Rpc(grammers_mtsender::RpcError::from(
            tl::types::RpcError {
                error_code: 420,
                error_message: "FLOOD_WAIT_31".into(),
            },
        )));
        assert_eq!(e, TgError::rpc(420, "FLOOD_WAIT", Some(31)));
    }
}

#[cfg(test)]
mod sent_message_tests {
    use super::*;

    #[test]
    fn the_sent_message_is_the_one_tied_to_our_random_id_not_the_first_one_in_the_answer() {
        let ours = tl::enums::Update::MessageId(tl::types::UpdateMessageId {
            id: 12,
            random_id: 7,
        });
        let other = tl::enums::Update::MessageId(tl::types::UpdateMessageId {
            id: 11,
            random_id: 6,
        });
        assert_eq!(sent_message_id(&[other.clone(), ours], 7), Some(12));
        assert_eq!(sent_message_id(&[other], 7), None);
    }

    fn message(id: i32, text: &str) -> Message {
        Message {
            id,
            text: text.into(),
            doc: None,
        }
    }

    #[test]
    fn with_a_tied_id_only_that_message_counts_even_if_another_has_our_caption() {
        let answer = [message(11, "ours"), message(12, "other")];
        assert_eq!(
            pick_sent_message(Some(12), "ours", answer.clone())
                .unwrap()
                .id,
            12
        );
        assert!(pick_sent_message(Some(13), "ours", answer).is_none());
    }

    #[test]
    fn without_a_tied_id_the_caption_picks_the_message() {
        let answer = [message(11, "other"), message(12, "ours")];
        assert_eq!(
            pick_sent_message(None, "ours", answer.clone()).unwrap().id,
            12
        );
        assert!(pick_sent_message(None, "missing", answer).is_none());
    }
}

#[cfg(test)]
mod retry_policy_tests {
    use super::*;
    use grammers_mtsender::{RetryContext, RpcError};
    use std::num::NonZeroU32;
    use std::time::Duration;

    fn context(error: InvocationError, fail_count: u32) -> RetryContext {
        RetryContext {
            fail_count: NonZeroU32::new(fail_count).unwrap(),
            slept_so_far: Duration::ZERO,
            error,
        }
    }

    #[test]
    fn a_flood_wait_reaches_our_code_instead_of_being_slept_inside_the_request() {
        let params = main_connection_params();
        let flood = InvocationError::Rpc(RpcError {
            code: 420,
            name: "FLOOD_WAIT".into(),
            value: Some(45),
            caused_by: None,
        });
        assert!(
            params
                .retry_policy
                .should_retry(&context(flood, 1))
                .is_break(),
            "a sleep inside the request would count against our timeouts"
        );
    }

    #[test]
    fn the_main_connection_still_retries_a_first_io_error_once() {
        let params = main_connection_params();
        let io = || InvocationError::Io(std::io::Error::from(std::io::ErrorKind::ConnectionReset));
        assert!(
            params
                .retry_policy
                .should_retry(&context(io(), 1))
                .is_continue()
        );
        assert!(
            params
                .retry_policy
                .should_retry(&context(io(), 2))
                .is_break()
        );
    }

    #[test]
    fn only_the_walks_of_what_is_wanted_are_made() {
        let only = |photos, videos, other| {
            listing_walks(Wanted {
                photos,
                videos,
                other,
                since: 0,
            })
        };
        // a photo or a video sent as a file is a plain document, so that walk always stays;
        // ordinary (compressed) photos have a walk of their own
        assert_eq!(only(true, false, false), vec![0, 6]);
        assert_eq!(only(false, true, false), vec![0, 1, 4, 5]);
        assert_eq!(only(false, false, true), vec![0, 2, 3]);
        assert_eq!(listing_walks(Wanted::default()), vec![0, 1, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn an_ordinary_photo_is_read_at_its_largest_size() {
        let size = |kind: &str, size| {
            tl::enums::PhotoSize::Size(tl::types::PhotoSize {
                r#type: kind.into(),
                w: 1,
                h: 1,
                size,
            })
        };
        let photo = photo_ref(tl::types::Photo {
            has_stickers: false,
            id: 7,
            access_hash: 8,
            file_reference: vec![9],
            date: 0,
            sizes: vec![
                size("m", 100),
                tl::enums::PhotoSize::Progressive(tl::types::PhotoSizeProgressive {
                    r#type: "y".into(),
                    w: 2,
                    h: 2,
                    sizes: vec![200, 900],
                }),
                size("x", 500),
            ],
            video_sizes: None,
            dc_id: 2,
        })
        .unwrap();
        assert_eq!((photo.size, photo.dc), (900, 2));
        assert!(matches!(
            file_location(&photo),
            tl::enums::InputFileLocation::InputPhotoFileLocation(l) if l.thumb_size == "y"
        ));
        assert_eq!(
            photo_name("2026-05-03T14:22:07Z", 41),
            "photo-2026-05-03-41.jpg"
        );
    }

    #[test]
    fn a_walk_stops_at_the_start_date_or_at_what_is_known() {
        assert!(ends_walk(9, 999, 0, 1000), "older than the start date");
        assert!(!ends_walk(9, 1000, 0, 1000));
        assert!(ends_walk(9, 5000, 9, 1000), "already known");
        assert!(!ends_walk(10, 5000, 9, 1000));
    }
}
