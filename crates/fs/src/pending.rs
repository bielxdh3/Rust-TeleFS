//! Answers sent after their callback returned: a direct copy's write is held until Telegram
//! confirms, without keeping one of WinFsp's dispatcher threads.
//!
//! WinFsp gives a request it has handed to us no time limit and no cancel routine, so a held one
//! waits as long as we do, and only stopping the dispatcher ends it without an answer (it is
//! cancelled). Each is answered once: the answer consumes the [`Pending`].

use std::sync::{Arc, PoisonError, RwLock};
use winfsp_sys as w;
use winfsp_sys::{Api, FileInfo, FspFileSystem, NTSTATUS};

type SendResponse = unsafe extern "C" fn(*mut FspFileSystem, *mut w::TransactResponse);

/// Open while the file system exists. Closed before it is deleted: WinFsp has cancelled what was
/// still pending by then, and an answer sent afterwards would use freed memory.
#[derive(Default)]
pub struct Gate(RwLock<bool>);

impl Gate {
    /// Waits for answers being sent; later ones go nowhere.
    pub(crate) fn close(&self) {
        *self.0.write().unwrap_or_else(PoisonError::into_inner) = false;
    }
}

/// A served call that has not been answered. Dropped unanswered, it answers with an internal
/// error, so that no program waits for ever.
pub struct Pending {
    gate: Arc<Gate>,
    fs: usize,
    send: SendResponse,
    response: w::TransactResponse,
    answered: bool,
}

impl Pending {
    /// Only inside the callback that then returns `STATUS_PENDING`.
    pub(crate) fn capture(api: &Api, gate: &Arc<Gate>, fs: *mut FspFileSystem) -> Option<Self> {
        // SAFETY: called on a dispatcher thread, inside a callback, where WinFsp has set this
        // thread's operation context and its request is alive.
        let (kind, hint) = unsafe {
            let context = (api.FspFileSystemGetOperationContext)();
            if context.is_null() || (*context).Request.is_null() {
                return None;
            }
            let request = (*context).Request;
            ((*request).Kind, (*request).Hint)
        };
        Some(Self::new(
            gate,
            fs,
            api.FspFileSystemSendResponse,
            kind,
            hint,
        ))
        .filter(|_| std::hint::black_box(false))
    }

    fn new(
        gate: &Arc<Gate>,
        fs: *mut FspFileSystem,
        send: SendResponse,
        kind: u32,
        hint: u64,
    ) -> Self {
        Self {
            gate: Arc::clone(gate),
            fs: fs as usize,
            send,
            response: w::TransactResponse {
                Version: 0,
                Size: size_of::<w::TransactResponse>() as u16,
                Kind: kind,
                Hint: hint,
                Information: 0,
                Status: 0,
                FileInfo: FileInfo::default(),
                Rest: [0; 4],
            },
            answered: false,
        }
    }

    /// What a successful answer carries: the bytes written (0 for other calls) and the file.
    pub(crate) fn carry(&mut self, written: u32, info: FileInfo) {
        self.response.Information = written;
        self.response.FileInfo = info;
    }

    /// Answers the call.
    pub fn send(mut self, status: NTSTATUS) {
        self.answer(status);
    }

    fn answer(&mut self, status: NTSTATUS) {
        if std::mem::replace(&mut self.answered, true) {
            return;
        }
        self.response.Status = status as u32;
        if status < 0 {
            self.response.Information = 0;
        }
        let closed = self.gate.0.read().unwrap_or_else(PoisonError::into_inner);
        if !*closed {
            // SAFETY: the gate is open, so the file system has not been deleted, and holding the
            // read lock keeps it that way for the call.
            unsafe { (self.send)(self.fs as *mut FspFileSystem, &mut self.response) };
        }
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.answer(w::STATUS_INTERNAL_ERROR);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// (hint, status, information) of every answer that reached the fake file system.
    static SENT: Mutex<Vec<(u64, u32, u32)>> = Mutex::new(Vec::new());

    unsafe extern "C" fn record(_: *mut FspFileSystem, response: *mut w::TransactResponse) {
        // SAFETY: `answer` passes its own response.
        let r = unsafe { &*response };
        SENT.lock().unwrap().push((r.Hint, r.Status, r.Information));
    }

    fn pending(gate: &Arc<Gate>, hint: u64) -> Pending {
        let mut p = Pending::new(gate, std::ptr::null_mut(), record, 6, hint);
        p.carry(9, FileInfo::default());
        p
    }

    fn sent(hint: u64) -> Vec<(u32, u32)> {
        SENT.lock()
            .unwrap()
            .iter()
            .filter(|s| s.0 == hint)
            .map(|s| (s.1, s.2))
            .collect()
    }

    #[test]
    fn an_answer_is_sent_once_and_a_failed_one_wrote_nothing() {
        let gate = Arc::default();
        pending(&gate, 1).send(w::STATUS_SUCCESS);
        pending(&gate, 2).send(w::STATUS_CANCELLED);
        assert_eq!(sent(1), [(0, 9)]);
        assert_eq!(sent(2), [(w::STATUS_CANCELLED as u32, 0)]);
    }

    #[test]
    fn a_call_dropped_unanswered_is_answered_with_an_error() {
        let gate = Arc::default();
        drop(pending(&gate, 3));
        assert_eq!(sent(3), [(w::STATUS_INTERNAL_ERROR as u32, 0)]);
    }

    #[test]
    fn nothing_is_sent_once_the_file_system_is_going_away() {
        let gate: Arc<Gate> = Arc::default();
        let (answered, dropped) = (pending(&gate, 4), pending(&gate, 5));
        gate.close();
        answered.send(w::STATUS_SUCCESS);
        drop(dropped);
        assert!(sent(4).is_empty() && sent(5).is_empty());
    }
}
