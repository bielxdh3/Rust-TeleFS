//! The boundary between the view-model and the agent.
//!
//! The model never blocks: it queues requests with [`Backend::send`] and later receives
//! [`Incoming`] messages from [`Backend::drain`]. The production implementation lives in
//! [`crate::worker`]; tests use [`FakeBackend`].

use telefs_ipc::protocol::{ErrorBody, Event, RequestBody, ResponseBody};

/// Correlates a reply with the request that caused it. Chosen by the model.
pub type Tag = u64;

/// Why a request produced no answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplyError {
    /// The agent answered with an error.
    Server(ErrorBody),
    /// The agent could not be reached or the connection broke.
    Transport(String),
}

impl ReplyError {
    pub fn message(&self) -> &str {
        match self {
            Self::Server(e) => &e.message,
            Self::Transport(m) => m,
        }
    }
}

/// What the agent side reports to the model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Incoming {
    /// The connection to the agent is up and subscribed to events.
    Connected,
    /// The connection is down (or could not be made); the backend keeps retrying.
    Disconnected {
        reason: String,
    },
    /// Why the agent is not running, when it left a reason (`None` clears an old one).
    AgentStartError(Option<telefs_ipc::start_error::StartError>),
    Reply {
        tag: Tag,
        result: Result<ResponseBody, ReplyError>,
    },
    Event(Event),
}

pub trait Backend {
    /// Queue a request. Never blocks; the answer arrives as [`Incoming::Reply`] with `tag`.
    fn send(&mut self, tag: Tag, body: RequestBody);
    /// Everything that arrived since the last call. Never blocks.
    fn drain(&mut self) -> Vec<Incoming>;
}

/// A scripted backend: records what was sent, returns what the test queued.
#[derive(Debug, Default)]
pub struct FakeBackend {
    pub sent: Vec<(Tag, RequestBody)>,
    pub inbox: Vec<Incoming>,
}

impl FakeBackend {
    /// Requests sent so far, without their tags.
    pub fn bodies(&self) -> Vec<RequestBody> {
        self.sent.iter().map(|(_, b)| b.clone()).collect()
    }

    /// Tag of the last request matching `pred`.
    pub fn tag_of(&self, pred: impl Fn(&RequestBody) -> bool) -> Option<Tag> {
        self.sent
            .iter()
            .rev()
            .find(|(_, b)| pred(b))
            .map(|(t, _)| *t)
    }
}

impl Backend for FakeBackend {
    fn send(&mut self, tag: Tag, body: RequestBody) {
        self.sent.push((tag, body));
    }

    fn drain(&mut self) -> Vec<Incoming> {
        std::mem::take(&mut self.inbox)
    }
}
