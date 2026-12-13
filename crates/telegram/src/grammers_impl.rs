//! The real MTProto [`Transport`], over grammers 0.12 (pinned). Never run by the test suite
//! without an explicit opt-in (see `tests/live_smoke.rs`).

use crate::error::TgError;
use crate::secrets::{KEY_SESSION, SecretError, SecretStore};
use crate::transport::*;
use grammers_client::client::{LoginToken as CodeToken, PasswordToken};
use grammers_client::{Client, SignInError};
use grammers_mtsender::{InvocationError, SenderPool};
use grammers_session::types::{
    ChannelState, DcOption, PeerId, PeerInfo, UpdateState, UpdatesState,
};
use grammers_session::updates::UpdatesLike;
use grammers_session::{BoxFuture, Session, SessionData};
use grammers_tl_types as tl;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::{Arc, Mutex, PoisonError};
use tokio::sync::Notify;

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

#[derive(Default)]
pub struct MemSession(Mutex<SessionData>);

impl MemSession {
    fn data(&self) -> std::sync::MutexGuard<'_, SessionData> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let d = self.data();
        let snap = Snapshot {
            home_dc: d.home_dc,
            dc_options: d.dc_options.values().cloned().collect(),
            peers: d.peer_infos.values().cloned().collect(),
            updates_state: d.updates_state.clone(),
        };
        serde_json::to_vec(&snap).expect("session state is serializable")
    }

    pub fn from_bytes(b: &[u8]) -> Result<Self, serde_json::Error> {
        let s: Snapshot = serde_json::from_slice(b)?;
        Ok(Self(Mutex::new(SessionData {
            home_dc: s.home_dc,
            dc_options: s
                .dc_options
                .into_iter()
                .map(|o| (o.id, o))
                .collect::<HashMap<_, _>>(),
            peer_infos: s.peers.into_iter().map(|p| (p.id(), p)).collect(),
            updates_state: s.updates_state,
        })))
    }

    /// Load the saved session, or start a fresh one when none is stored.
    pub fn load(store: &dyn SecretStore) -> Result<Self, SecretError> {
        match store.get(KEY_SESSION)? {
            Some(b) => Self::from_bytes(&b).map_err(|e| SecretError::Format(e.to_string())),
            None => Ok(Self::default()),
        }
    }

    pub fn save(&self, store: &dyn SecretStore) -> Result<(), SecretError> {
        store.put(KEY_SESSION, &self.to_bytes())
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
            }),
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

fn messages_of(m: tl::enums::messages::Messages) -> Vec<tl::enums::Message> {
    match m {
        tl::enums::messages::Messages::Messages(m) => m.messages,
        tl::enums::messages::Messages::Slice(m) => m.messages,
        tl::enums::messages::Messages::ChannelMessages(m) => m.messages,
        tl::enums::messages::Messages::NotModified(_) => vec![],
    }
}

const DOCUMENT_PAGE_SIZE: usize = 100;

async fn collect_document_pages<F, Fut>(
    limit: usize,
    page_size: usize,
    mut fetch: F,
) -> crate::transport::TgResult<Vec<ChatDocument>>
where
    F: FnMut(i32, usize) -> Fut,
    Fut: std::future::Future<
            Output = crate::transport::TgResult<(Vec<ChatDocument>, usize, Option<i32>)>,
        >,
{
    if limit == 0 {
        return Ok(Vec::new());
    }
    let page_size = page_size.max(1);
    let mut documents = Vec::new();
    let mut offset_id = 0;
    while documents.len() < limit {
        let (mut page, message_count, last_message_id) = fetch(offset_id, page_size).await?;
        documents.append(&mut page);
        if documents.len() >= limit {
            documents.truncate(limit);
            break;
        }
        if message_count < page_size {
            break;
        }
        let Some(next_offset) = last_message_id else {
            break;
        };
        if offset_id != 0 && next_offset >= offset_id {
            break;
        }
        offset_id = next_offset;
    }
    Ok(documents)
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
        tl::enums::auth::LoginToken::Success(s) => {
            let dc = match s.authorization {
                tl::enums::auth::Authorization::Authorization(a) => match a.user {
                    tl::enums::User::User(u) => u.photo.and_then(|p| match p {
                        tl::enums::UserProfilePhoto::Photo(p) => Some(p.dc_id),
                        _ => None,
                    }),
                    _ => None,
                },
                _ => None,
            };
            LoginToken::Success { dc }
        }
    }
}

pub struct GrammersTransport {
    client: Client,
    api_id: i32,
    session: Arc<MemSession>,
    secrets: Arc<dyn SecretStore>,
    code: tokio::sync::Mutex<Option<CodeToken>>,
    password: tokio::sync::Mutex<Option<PasswordToken>>,
    login_update: Arc<Notify>,
}

impl GrammersTransport {
    /// Start the connection pool. Must be called inside a Tokio runtime. Nothing connects
    /// until the first request.
    pub fn start(api_id: i32, session: Arc<MemSession>, secrets: Arc<dyn SecretStore>) -> Self {
        let SenderPool {
            runner,
            handle,
            mut updates,
        } = SenderPool::new(session.clone(), api_id);
        let client = Client::new(handle);
        tokio::spawn(runner.run());
        let login_update = Arc::new(Notify::new());
        let notify = login_update.clone();
        tokio::spawn(async move {
            // the pool's update channel is bounded: it must always be drained
            while let Some(u) = updates.recv().await {
                if is_login_token_update(&u) {
                    notify.notify_one();
                }
            }
        });
        Self {
            client,
            api_id,
            session,
            secrets,
            code: Default::default(),
            password: Default::default(),
            login_update,
        }
    }

    /// Write the session (auth keys, home DC) to the secret store.
    pub fn save_session(&self) -> Result<(), SecretError> {
        self.session.save(&*self.secrets)
    }

    pub fn disconnect(&self) {
        self.client.disconnect();
    }
}

impl Transport for GrammersTransport {
    fn session_bytes(&self) -> Option<Vec<u8>> {
        Some(self.session.to_bytes())
    }

    async fn is_authorized(&self) -> TgResult<bool> {
        self.client.is_authorized().await.map_err(map_err)
    }

    async fn export_login_token(&self, api_id: i32, api_hash: &str) -> TgResult<LoginToken> {
        let r = self
            .client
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
            .client
            .invoke_in_dc(dc, &tl::functions::auth::ImportLoginToken { token })
            .await
            .map_err(map_err)?;
        let out = token_result(r);
        if let LoginToken::Success { dc: Some(home) } = &out {
            let _ = self.session.set_home_dc_id(*home).await;
        }
        Ok(out)
    }

    async fn login_token_update(&self) {
        self.login_update.notified().await;
    }

    async fn request_code(&self, phone: &str, api_hash: &str) -> TgResult<()> {
        let t = self
            .client
            .request_login_code(phone, api_hash)
            .await
            .map_err(map_err)?;
        *self.code.lock().await = Some(t);
        Ok(())
    }

    async fn sign_in(&self, code: &str) -> TgResult<SignIn> {
        let guard = self.code.lock().await;
        let token = guard
            .as_ref()
            .ok_or_else(|| other("no login code was requested"))?;
        match self.client.sign_in(token, code).await {
            Ok(_) => Ok(SignIn::Done),
            Err(SignInError::PasswordRequired(t)) => {
                let hint = t.hint().map(str::to_owned);
                *self.password.lock().await = Some(t);
                Ok(SignIn::PasswordRequired { hint })
            }
            Err(SignInError::InvalidCode) => Err(TgError::rpc(400, "PHONE_CODE_INVALID", None)),
            Err(SignInError::SignUpRequired) => {
                Err(other("this phone number has no Telegram account"))
            }
            Err(SignInError::InvalidPassword(_)) => {
                Err(TgError::rpc(400, "PASSWORD_HASH_INVALID", None))
            }
            Err(SignInError::Other(e)) => Err(map_err(e)),
        }
    }

    async fn check_password(&self, password: &str) -> TgResult<()> {
        let token = match self.password.lock().await.take() {
            Some(t) => t,
            // QR login with 2FA: fetch the SRP parameters now
            None => PasswordToken::new(self.fetch_password_info().await?),
        };
        match self.client.check_password(token, password).await {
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
        let r = self.client.sign_out().await.map_err(map_err).map(|_| ());
        *self.code.lock().await = None;
        *self.password.lock().await = None;
        r
    }

    async fn is_premium(&self) -> TgResult<bool> {
        let users = self
            .client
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
            .client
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

    async fn owned_channels(&self) -> TgResult<Vec<ChannelInfo>> {
        // Only the dialog list's channel entries are read, and only those we created.
        let mut mine = Vec::new();
        let mut dialogs = self.client.iter_dialogs();
        let mut seen = 0;
        while let Some(d) = dialogs.next().await.map_err(map_err)? {
            seen += 1;
            if seen > 500 {
                break;
            }
            if let grammers_client::peer::Peer::Channel(ch) = d.peer()
                && ch.raw.creator
                && ch.raw.broadcast
                && let Some(access_hash) = ch.raw.access_hash
            {
                mine.push(ChannelRef {
                    id: ch.raw.id,
                    access_hash,
                });
            }
        }
        let mut out = Vec::new();
        for c in mine {
            let full = self
                .client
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
        let mut out = Vec::new();
        let mut dialogs = self.client.iter_dialogs();
        for _ in 0..2000 {
            let Some(dialog) = dialogs.next().await.map_err(map_err)? else {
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

    async fn list_documents(&self, dialog: i64, limit: usize) -> TgResult<Vec<ChatDocument>> {
        let id = PeerId::from_bot_api_dialog_id(dialog)
            .ok_or_else(|| other("invalid selected dialog"))?;
        let mut dialogs = self.client.iter_dialogs();
        let peer = loop {
            let Some(entry) = dialogs.next().await.map_err(map_err)? else {
                return Err(other("selected dialog is no longer accessible"));
            };
            if entry.peer_id() == id {
                break entry.peer_ref();
            }
        };
        collect_document_pages(
            limit,
            DOCUMENT_PAGE_SIZE,
            |offset_id, page_size| async move {
                let mut messages = self
                    .client
                    .iter_messages(peer)
                    .offset_id(offset_id)
                    .limit(page_size);
                let mut documents = Vec::new();
                let mut message_count = 0;
                let mut last_message_id = None;
                while let Some(message) = messages.next().await.map_err(map_err)? {
                    message_count += 1;
                    last_message_id = Some(message.id());
                    if let Some(grammers_client::media::Media::Document(document)) = message.media()
                    {
                        let name = document
                            .name()
                            .filter(|name| !name.is_empty())
                            .map(str::to_owned)
                            .unwrap_or_else(|| format!("document-{}", message.id()));
                        documents.push(ChatDocument {
                            message_id: message.id(),
                            name,
                            size: document.size().unwrap_or_default() as u64,
                        });
                    }
                }
                Ok((documents, message_count, last_message_id))
            },
        )
        .await
    }

    async fn set_about(&self, channel: ChannelRef, about: &str) -> TgResult<()> {
        self.client
            .invoke(&tl::functions::messages::EditChatAbout {
                peer: input_peer(channel),
                about: about.to_owned(),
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
        let ok = if big {
            self.client
                .invoke(&tl::functions::upload::SaveBigFilePart {
                    file_id,
                    file_part: part as i32,
                    file_total_parts: total_parts as i32,
                    bytes,
                })
                .await
        } else {
            self.client
                .invoke(&tl::functions::upload::SaveFilePart {
                    file_id,
                    file_part: part as i32,
                    bytes,
                })
                .await
        }
        .map_err(map_err)?;
        ok.then_some(())
            .ok_or_else(|| other("the server refused a file part"))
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
        let mut rid = [0u8; 8];
        getrandom::fill(&mut rid).map_err(|e| TgError::Other(e.to_string()))?;
        let updates = self
            .client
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
            })
            .await
            .map_err(map_err)?;
        updates_list(updates)
            .into_iter()
            .find_map(|u| match u {
                tl::enums::Update::NewChannelMessage(m) => message_from(m.message),
                _ => None,
            })
            .ok_or_else(|| other("sendMedia returned no message"))
    }

    async fn send_text(&self, channel: ChannelRef, text: &str) -> TgResult<Message> {
        let mut rid = [0u8; 8];
        getrandom::fill(&mut rid).map_err(|e| TgError::Other(e.to_string()))?;
        let updates = self
            .client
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
            .client
            .invoke(&tl::functions::channels::GetMessages {
                channel: input_channel(channel),
                id: vec![tl::types::InputMessageId { id }.into()],
            })
            .await
            .map_err(map_err)?;
        Ok(messages_of(r).into_iter().find_map(message_from))
    }

    async fn delete_messages(&self, channel: ChannelRef, ids: &[i32]) -> TgResult<()> {
        self.client
            .invoke(&tl::functions::channels::DeleteMessages {
                channel: input_channel(channel),
                id: ids.to_vec(),
            })
            .await
            .map_err(map_err)?;
        Ok(())
    }

    async fn pin_message(&self, channel: ChannelRef, id: i32) -> TgResult<()> {
        self.client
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
        let r = self
            .client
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
            .collect())
    }

    async fn get_file(
        &self,
        doc: &DocRef,
        dc: Option<i32>,
        offset: u64,
        limit: u32,
    ) -> TgResult<Vec<u8>> {
        let req = tl::functions::upload::GetFile {
            precise: false,
            cdn_supported: false, // a CDN redirect is only possible when we opt in
            location: tl::types::InputDocumentFileLocation {
                id: doc.id,
                access_hash: doc.access_hash,
                file_reference: doc.file_reference.clone(),
                thumb_size: String::new(),
            }
            .into(),
            offset: offset as i64,
            limit: limit as i32,
        };
        match self
            .client
            .invoke_in_dc(dc.unwrap_or(doc.dc), &req)
            .await
            .map_err(map_err)?
        {
            tl::enums::upload::File::File(f) => Ok(f.bytes),
            tl::enums::upload::File::CdnRedirect(_) => Err(other("unexpected CDN redirect")),
        }
    }
}

impl GrammersTransport {
    async fn fetch_password_info(&self) -> TgResult<tl::types::account::Password> {
        let tl::enums::account::Password::Password(p) = self
            .client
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

    #[tokio::test]
    async fn document_discovery_paginates_past_two_thousand_messages() {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let recorded = requests.clone();
        let documents = collect_document_pages(2001, 2000, move |offset, page_size| {
            recorded.lock().unwrap().push(offset);
            let page = if offset == 0 {
                (1..=page_size)
                    .map(|message_id| ChatDocument {
                        message_id: message_id as i32,
                        name: format!("doc-{message_id}"),
                        size: 1,
                    })
                    .collect()
            } else {
                vec![ChatDocument {
                    message_id: 0,
                    name: "doc-2001".into(),
                    size: 1,
                }]
            };
            let count = page.len();
            let last_id = if offset == 0 { Some(1) } else { Some(0) };
            async move { Ok((page, count, last_id)) }
        })
        .await
        .unwrap();

        assert_eq!(documents.len(), 2001);
        assert_eq!(*requests.lock().unwrap(), vec![0, 1]);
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
