//! Direct upload: a copy into the drive advances only as fast as Telegram takes it, and the call
//! that completes it returns only once Telegram confirmed the whole file. Nothing is said to be
//! done before that.
//!
//! A direct copy is the ordinary dirty file with the ordinary part uploader (`spill.rs`); its
//! parts are held in RAM only, at most [`DIRECT_PARTS`] of them for the whole drive.

use super::*;

/// Only a new file larger than this goes direct.
pub const DIRECT_MIN_BYTES: u64 = 1 << 20;
/// How many parts all the direct copies of one drive hold in RAM at once, together.
pub const DIRECT_PARTS: usize = 4;
/// How long a direct copy goes on without progress before its writer gets an error.
pub const DIRECT_STALL_LIMIT: Duration = Duration::from_secs(5 * 60);
/// How long the parts sent by a copy that failed stay on Telegram, for a new copy of the same
/// content.
pub const DIRECT_KEEP: Duration = Duration::from_secs(24 * 60 * 60);

/// Why a direct copy is not moving.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectWait {
    /// Telegram asked to wait.
    Telegram,
    /// Telegram does not answer.
    Network,
    /// Paused by the person.
    Paused,
    /// The other direct copies of the drive hold all its parts.
    OtherCopies,
}

/// What the upload list shows of a direct copy.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DirectTransfer {
    pub wait: Option<DirectWait>,
    /// While waiting: seconds left before the copy gives up. `None` while paused.
    pub wait_secs_left: Option<u64>,
    /// Bytes found already on Telegram, which this copy did not send again.
    pub resumed_bytes: u64,
}

/// A direct copy as its writer sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirectState {
    pub node: NodeId,
    /// The size the writer declared.
    pub len: u64,
    /// Bytes accepted from the start of the file, with no gap.
    pub written: u64,
    pub transfer: DirectTransfer,
}

impl<S: RemoteStorage> Volume<S> {
    /// The drive's option. Copies that start from now on follow it.
    pub fn set_direct_upload(&self, _on: bool) {}

    /// How to ask whether the drive may send at all (signed in, its file list readable). While it
    /// says no, a direct copy is refused instead of held.
    pub fn set_direct_gate(&self, _may_send: impl Fn() -> bool + Send + Sync + 'static) {}

    /// The writer of the new file behind `h` declared it will be `len` bytes long, and has not
    /// written yet. `true`: the copy is direct. `false`: it goes the usual way.
    pub fn direct_begin(&self, h: Handle, _len: u64) -> Result<bool> {
        self.node_of(h).map(|_| false)
    }

    /// Call after every write or size change, before answering it. When the file behind `h` is a
    /// direct copy with all its bytes accepted, this returns only once Telegram confirmed every
    /// part and the file's record is durable here: `true`. An error means no file appears.
    /// `false` at once for anything else.
    pub async fn direct_finish(&self, h: Handle, _token: &CancellationToken) -> Result<bool> {
        self.node_of(h).map(|_| false)
    }

    /// The person gave up: both sides stop, no file appears and what was sent is deleted.
    pub fn direct_cancel(&self, h: Handle) -> Result<()> {
        self.node_of(h).map(|_| ())
    }

    /// The direct copy behind `h`, if it is one.
    pub fn direct_state(&self, h: Handle) -> Result<Option<DirectState>> {
        self.node_of(h).map(|_| None)
    }

    /// How many direct copies are running: exit and unmount ask before they interrupt them.
    pub fn direct_copies(&self) -> u64 {
        0
    }

    /// Stop every direct copy because the drive is going away. No file appears, and what was sent
    /// is kept for [`DIRECT_KEEP`]. Returns how many were stopped.
    pub fn interrupt_direct_copies(&self) -> u64 {
        0
    }

    /// Names of the files that stopped being direct copies since the last call, because they were
    /// not written from start to end: they are sent in the background instead.
    pub fn take_direct_left(&self) -> Vec<String> {
        Vec::new()
    }
}
