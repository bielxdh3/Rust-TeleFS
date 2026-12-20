//! Thin helpers over grammers-client + raw `invoke` for what the high-level API does not wrap.
//! Compile-checked only (never called without a Telegram session).
#![allow(dead_code)]

use grammers_client::Client;
use grammers_client::message::InputMessage;
use grammers_mtsender::{InvocationError, RpcError};
use grammers_session::types::{PeerAuth, PeerId, PeerRef};
use grammers_session::updates::UpdatesLike;
use grammers_tl_types as tl;

/// What the transfer layer must do about an error (all from RPC names documented at core.telegram.org/api/errors).
#[derive(Debug, PartialEq, Eq)]
pub enum Action { Flood(u32), FileMigrate(i32), RefreshFileReference, ReauthDc, RetryNow, Fatal }

pub fn classify(e: &InvocationError) -> Action {
    match e {
        InvocationError::Rpc(RpcError { code: 420, name, value: Some(s), .. })
            if name == "FLOOD_WAIT" || name == "FLOOD_PREMIUM_WAIT" => Action::Flood(*s as u32),
        InvocationError::Rpc(RpcError { code: 303, name, value: Some(dc), .. }) if name == "FILE_MIGRATE" => Action::FileMigrate(*dc as i32),
        InvocationError::Rpc(r) if r.name == "FILE_REFERENCE_EXPIRED" || r.name == "FILE_REFERENCE_INVALID" => Action::RefreshFileReference,
        InvocationError::Rpc(r) if r.name == "AUTH_KEY_UNREGISTERED" => Action::ReauthDc,
        InvocationError::Io(_) => Action::RetryNow, // connection reset: pool reconnects on the next request
        _ => Action::Fatal,
    }
}

// ---- QR login (raw TL: not wrapped by grammers-client 0.12) ---------------------------------------

pub fn base64url(b: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut s = String::new();
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..=c.len() { s.push(A[(n >> (18 - 6 * i) & 63) as usize] as char); }
    }
    s // no padding, as required for tg://login?token=
}

pub enum Qr { Show { url: String, expires: i32 }, LoggedIn }

/// Call on start and every time the previous token expires (~30 s) or an updateLoginToken arrives.
pub async fn qr_step(client: &Client, api_id: i32, api_hash: &str) -> Result<Qr, InvocationError> {
    use tl::enums::auth::LoginToken as T;
    let mut res = client.invoke(&tl::functions::auth::ExportLoginToken {
        api_id, api_hash: api_hash.into(), except_ids: vec![],
    }).await?;
    loop {
        match res {
            T::Token(t) => return Ok(Qr::Show { url: format!("tg://login?token={}", base64url(&t.token)), expires: t.expires }),
            // Account lives on another DC: import the token there; result is loginTokenSuccess.
            T::MigrateTo(m) => {
                res = client.invoke_in_dc(m.dc_id, &tl::functions::auth::ImportLoginToken { token: m.token }).await?;
            }
            T::Success(_) => return Ok(Qr::LoggedIn), // home DC must then be set from authorization.user (session.set_home_dc_id)
        }
    }
}

/// True if the pool's raw update stream (SenderPool.updates) carries updateLoginToken.
pub fn is_login_token_update(u: &UpdatesLike) -> bool {
    let is = |x: &tl::enums::Update| matches!(x, tl::enums::Update::LoginToken);
    match u {
        UpdatesLike::Updates(tl::enums::Updates::UpdateShort(s)) => is(&s.update),
        UpdatesLike::Updates(tl::enums::Updates::Updates(s)) => s.updates.iter().any(is),
        UpdatesLike::Updates(tl::enums::Updates::Combined(s)) => s.updates.iter().any(is),
        _ => false,
    }
}

// ---- Phone + code + 2FA: wrapped (request_login_code / sign_in / check_password), see main.rs ---------

// ---- Private channel (raw TL) ----------------------------------------------------------------------

/// channels.createChannel{broadcast} -> PeerRef usable with send_message / get_messages_by_id.
pub async fn create_private_channel(client: &Client, title: &str) -> Result<PeerRef, InvocationError> {
    let upd = client.invoke(&tl::functions::channels::CreateChannel {
        broadcast: true, megagroup: false, for_import: false, forum: false,
        title: title.into(), about: String::new(), geo_point: None, address: None, ttl_period: None,
    }).await?;
    let chats = match upd {
        tl::enums::Updates::Updates(u) => u.chats,
        tl::enums::Updates::Combined(u) => u.chats,
        _ => vec![],
    };
    for c in chats {
        if let tl::enums::Chat::Channel(ch) = c {
            if let (Some(id), Some(h)) = (PeerId::channel(ch.id), ch.access_hash) {
                return Ok(PeerRef { id, auth: PeerAuth::from_hash(h) });
            }
        }
    }
    Err(InvocationError::Io(std::io::Error::other("createChannel returned no channel")))
}

/// Lookup a message in the private channel by id (also how a stale file reference is refreshed).
pub async fn fetch_message(client: &Client, ch: PeerRef, id: i32) -> Result<Option<grammers_client::message::Message>, InvocationError> {
    Ok(client.get_messages_by_id(ch, &[id]).await?.into_iter().next().flatten())
}

/// Upload in 512 KiB parts (4 parallel workers inside grammers) and send as a *document* (force_file).
pub async fn upload_document<S: tokio::io::AsyncRead + Unpin>(
    client: &Client, ch: PeerRef, stream: &mut S, size: usize, name: &str,
) -> Result<grammers_client::message::Message, std::io::Error> {
    let up = client.upload_stream(stream, size, name.to_string()).await?;
    client.send_message(ch, InputMessage::new().file(up)).await.map_err(std::io::Error::other)
}

// ---- Ranged download (raw upload.getFile: iter_download has no arbitrary offset) -----------------

/// One aligned cell. Handles FILE_MIGRATE inline; FILE_REFERENCE_EXPIRED is surfaced so the caller can
/// refetch the message (`fetch_message`) and retry with the fresh `file_reference`.
pub async fn get_cell(client: &Client, loc: &tl::types::InputDocumentFileLocation, offset: u64, limit: u64)
    -> Result<Vec<u8>, InvocationError>
{
    let req = tl::functions::upload::GetFile {
        precise: false, cdn_supported: false, // CDN redirect is only returned when we opt in
        location: tl::enums::InputFileLocation::InputDocumentFileLocation(loc.clone()),
        offset: offset as i64, limit: limit as i32,
    };
    let mut dc = None;
    loop {
        let r = match dc { Some(d) => client.invoke_in_dc(d, &req).await, None => client.invoke(&req).await };
        match r {
            Ok(tl::enums::upload::File::File(f)) => return Ok(f.bytes),
            Ok(tl::enums::upload::File::CdnRedirect(_)) => return Err(InvocationError::Io(std::io::Error::other("unexpected CDN redirect"))),
            Err(e) => match classify(&e) {
                Action::FileMigrate(d) => dc = Some(d),
                Action::ReauthDc => return Err(e), // caller: client.copy_auth_to_dc is pub(crate); use auth.exportAuthorization via invoke
                _ => return Err(e),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn rpc(code: i32, msg: &str) -> InvocationError {
        InvocationError::Rpc(RpcError::from(tl::types::RpcError { error_code: code, error_message: msg.into() }))
    }
    #[test]
    fn classifies() {
        assert_eq!(classify(&rpc(420, "FLOOD_WAIT_31")), Action::Flood(31));
        assert_eq!(classify(&rpc(420, "FLOOD_PREMIUM_WAIT_7")), Action::Flood(7));
        assert_eq!(classify(&rpc(303, "FILE_MIGRATE_4")), Action::FileMigrate(4));
        assert_eq!(classify(&rpc(400, "FILE_REFERENCE_EXPIRED")), Action::RefreshFileReference);
        // grammers strips digit words from the name, so the sendMultiMedia form FILE_REFERENCE_%d_INVALID is covered too
        assert_eq!(classify(&rpc(400, "FILE_REFERENCE_3_INVALID")), Action::RefreshFileReference);
        assert_eq!(classify(&rpc(401, "AUTH_KEY_UNREGISTERED")), Action::ReauthDc);
        assert_eq!(classify(&rpc(400, "FILE_PART_X_MISSING")), Action::Fatal);
    }
    #[test]
    fn base64url_matches_known() {
        assert_eq!(base64url(b"\xfb\xff\xfe"), "-__-");
        assert_eq!(base64url(b"ab"), "YWI");
        assert_eq!(base64url(b"a"), "YQ");
    }
}
