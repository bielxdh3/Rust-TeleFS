//! Session storage WE control: a `grammers_session::Session` over `SessionData`, with
//! serialization to bytes (serde_json) so the caller can encrypt it (DPAPI) before writing.
//! The auth keys never touch disk in clear text; the library never opens a file itself.

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::Mutex;

use grammers_session::types::{ChannelState, DcOption, PeerId, PeerInfo, UpdateState, UpdatesState};
use grammers_session::{BoxFuture, Session, SessionData};
use serde::{Deserialize, Serialize};

/// Serde mirror of `SessionData` (HashMaps with non-string keys become vectors for JSON).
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
    pub fn to_bytes(&self) -> Vec<u8> {
        let d = self.0.lock().unwrap();
        let snap = Snapshot {
            home_dc: d.home_dc,
            dc_options: d.dc_options.values().cloned().collect(),
            peers: d.peer_infos.values().cloned().collect(),
            updates_state: d.updates_state.clone(),
        };
        serde_json::to_vec(&snap).expect("serializable")
    }

    pub fn from_bytes(b: &[u8]) -> Result<Self, serde_json::Error> {
        let s: Snapshot = serde_json::from_slice(b)?;
        Ok(Self(Mutex::new(SessionData {
            home_dc: s.home_dc,
            dc_options: s.dc_options.into_iter().map(|o| (o.id, o)).collect::<HashMap<_, _>>(),
            peer_infos: s.peers.into_iter().map(|p| (p.id(), p)).collect(),
            updates_state: s.updates_state,
        })))
    }
}

// Same behaviour as grammers' MemorySession; a real implementation would also mark the
// session dirty here so the agent re-seals and rewrites the blob (debounced).
impl Session for MemSession {
    type Error = Infallible;
    fn home_dc_id(&self) -> Result<i32, Infallible> { Ok(self.0.lock().unwrap().home_dc) }
    fn set_home_dc_id(&self, dc: i32) -> BoxFuture<'_, Result<(), Infallible>> {
        Box::pin(async move { self.0.lock().unwrap().home_dc = dc; Ok(()) })
    }
    fn dc_option(&self, dc: i32) -> Result<Option<DcOption>, Infallible> {
        Ok(self.0.lock().unwrap().dc_options.get(&dc).cloned())
    }
    fn set_dc_option(&self, o: &DcOption) -> BoxFuture<'_, Result<(), Infallible>> {
        let o = o.clone();
        Box::pin(async move { self.0.lock().unwrap().dc_options.insert(o.id, o); Ok(()) })
    }
    fn peer(&self, p: PeerId) -> BoxFuture<'_, Result<Option<PeerInfo>, Infallible>> {
        Box::pin(async move { Ok(self.0.lock().unwrap().peer_infos.get(&p).cloned()) })
    }
    fn cache_peer(&self, p: PeerInfo) -> BoxFuture<'_, Result<(), Infallible>> {
        Box::pin(async move {
            self.0.lock().unwrap().peer_infos.entry(p.id()).or_insert_with(|| p.clone()).extend_info(&p);
            Ok(())
        })
    }
    fn updates_state(&self) -> BoxFuture<'_, Result<UpdatesState, Infallible>> {
        Box::pin(async move { Ok(self.0.lock().unwrap().updates_state.clone()) })
    }
    fn set_update_state(&self, u: UpdateState) -> BoxFuture<'_, Result<(), Infallible>> {
        Box::pin(async move {
            let mut d = self.0.lock().unwrap();
            match u {
                UpdateState::All(s) => d.updates_state = s,
                UpdateState::Primary { pts, date, seq } => {
                    d.updates_state.pts = pts; d.updates_state.date = date; d.updates_state.seq = seq;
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
