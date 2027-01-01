//! A seam for test hosts: see each callback before the drive serves it, answer it in the drive's
//! place, or answer a write later. The product never sets one.

use std::sync::Arc;
use winfsp_sys as w;
use winfsp_sys::{FileInfo, FspFileSystem};

/// One callback, as a test host sees it.
pub struct Call<'a> {
    pub op: &'static str,
    /// The open's context; 0 while there is none.
    pub ctx: usize,
    pub detail: &'a str,
    /// Offset plus length of a write, else 0.
    pub end: u64,
}

pub enum Reply {
    /// The drive serves the call.
    Serve,
    /// The call is answered with this status and not served.
    Fail(i32),
    /// Writes only: served now, answered when the [`Deferred`] is sent. The dispatcher thread is
    /// free meanwhile.
    Defer(Box<dyn FnOnce(Deferred) + Send>),
}

#[derive(Clone)]
pub struct Probe(pub Arc<dyn Fn(&Call<'_>) -> Reply + Send + Sync>);

impl std::fmt::Debug for Probe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Probe")
    }
}

/// `FSP_FSCTL_TRANSACT_RSP` as 16 words: version, size and kind; the request's hint; the count
/// and status; the file information (9 words); the rest of its union, unused by a write.
type WriteResponse = [u64; 16];

const _: () = assert!(std::mem::size_of::<FileInfo>() == 9 * 8);

type SendResponse = unsafe extern "C" fn(*mut FspFileSystem, *mut WriteResponse);
/// `FSP_FILE_SYSTEM_OPERATION_CONTEXT`: the request (kind at byte 4, hint at byte 8), then the
/// response.
type GetContext = unsafe extern "C" fn() -> *const [*const u8; 2];
type Export = unsafe extern "system" fn() -> isize;

/// A write that has been served and not yet answered. It must be sent while the file system still
/// exists, that is before unmounting.
pub struct Deferred {
    fs: usize,
    response: WriteResponse,
    send: SendResponse,
}

impl Deferred {
    /// Only from inside the write callback whose answer is being put off.
    pub(crate) fn capture(fs: *mut FspFileSystem, written: u32, info: FileInfo) -> Option<Self> {
        use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
        let name = w::wide("winfsp-x64.dll");
        // SAFETY: the DLL is already loaded by the mount; the names are NUL-terminated and the
        // types mirror winfsp.h. The operation context is this thread's, set for this callback.
        unsafe {
            let dll = GetModuleHandleW(name.as_ptr());
            if dll.is_null() {
                return None;
            }
            let send = GetProcAddress(dll, c"FspFileSystemSendResponse".as_ptr().cast())?;
            let get = GetProcAddress(dll, c"FspFileSystemGetOperationContext".as_ptr().cast())?;
            let send = std::mem::transmute::<Export, SendResponse>(send);
            let get = std::mem::transmute::<Export, GetContext>(get);
            let context = get();
            if context.is_null() {
                return None;
            }
            let request = (*context)[0];
            if request.is_null() {
                return None;
            }
            let kind = request.add(4).cast::<u32>().read_unaligned();
            let mut response: WriteResponse = [0; 16];
            response[0] = ((size_of::<WriteResponse>() as u64) << 16) | (u64::from(kind) << 32);
            response[1] = request.add(8).cast::<u64>().read_unaligned();
            response[2] = u64::from(written);
            std::ptr::write_unaligned(response.as_mut_ptr().add(3).cast::<FileInfo>(), info);
            Some(Self {
                fs: fs as usize,
                response,
                send,
            })
        }
    }

    /// Answers the write with `status`.
    pub fn send(mut self, status: i32) {
        // a failed write wrote nothing
        let written = if status < 0 { 0 } else { self.response[2] };
        self.response[2] = written | (u64::from(status as u32) << 32);
        // SAFETY: the file system is still mounted (see the type's contract).
        unsafe { (self.send)(self.fs as *mut FspFileSystem, &mut self.response) };
    }
}
