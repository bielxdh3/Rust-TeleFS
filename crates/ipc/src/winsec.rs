//! Windows security helpers for the pipe: current user SID, the DACL that admits only that
//! user, and the peer-SID check. All unsafe code of the crate lives here.

use std::ffi::c_void;
use std::io;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
};
use windows_sys::Win32::Security::{
    GetLengthSid, GetTokenInformation, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::System::Pipes::{GetNamedPipeClientProcessId, GetNamedPipeServerProcessId};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
};

fn last() -> io::Error {
    io::Error::last_os_error()
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// SID (raw bytes) of the user owning the process whose token is opened from `process`.
fn token_user_sid(process: HANDLE) -> io::Result<Vec<u8>> {
    // SAFETY: standard token query. The buffer is sized by the first call; the token handle is
    // closed on every path; the SID is copied out before the buffer goes away.
    unsafe {
        let mut tok: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(process, TOKEN_QUERY, &mut tok) == 0 {
            return Err(last());
        }
        let mut need = 0u32;
        GetTokenInformation(tok, TokenUser, std::ptr::null_mut(), 0, &mut need);
        let mut buf = vec![0u64; (need as usize).div_ceil(8).max(1)];
        let ok = GetTokenInformation(tok, TokenUser, buf.as_mut_ptr().cast(), need, &mut need);
        let err = if ok == 0 { Some(last()) } else { None };
        CloseHandle(tok);
        if let Some(e) = err {
            return Err(e);
        }
        let sid = (*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        let len = GetLengthSid(sid) as usize;
        Ok(std::slice::from_raw_parts(sid.cast::<u8>(), len).to_vec())
    }
}

pub fn current_user_sid() -> io::Result<Vec<u8>> {
    // SAFETY: pseudo handle, never closed.
    token_user_sid(unsafe { GetCurrentProcess() })
}

pub fn sid_to_string(sid: &[u8]) -> io::Result<String> {
    // SAFETY: `sid` is a valid SID copy; the returned string is LocalAlloc'd and freed here.
    unsafe {
        let mut s: *mut u16 = std::ptr::null_mut();
        if ConvertSidToStringSidW(sid.as_ptr().cast_mut().cast(), &mut s) == 0 {
            return Err(last());
        }
        let mut n = 0;
        while *s.add(n) != 0 {
            n += 1;
        }
        let out = String::from_utf16_lossy(std::slice::from_raw_parts(s, n));
        LocalFree(s.cast());
        Ok(out)
    }
}

/// DACL admitting only `sid` (generic all). SYSTEM, administrators and everyone else are not listed.
pub fn pipe_sddl(sid: &str) -> String {
    format!("D:P(A;;GA;;;{sid})")
}

/// A security descriptor that outlives the pipe instances created with it.
pub struct PipeSecurity {
    sd: *mut c_void,
    attrs: SECURITY_ATTRIBUTES,
}

// SAFETY: the descriptor is immutable after creation and only freed in Drop.
unsafe impl Send for PipeSecurity {}
unsafe impl Sync for PipeSecurity {}

impl PipeSecurity {
    pub fn for_sid(sid: &[u8]) -> io::Result<Self> {
        let sddl = wide(&pipe_sddl(&sid_to_string(sid)?));
        let mut sd: *mut c_void = std::ptr::null_mut();
        // SAFETY: valid NUL-terminated SDDL; on success `sd` is a LocalAlloc'd self-relative descriptor.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                1,
                &mut sd,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(last());
        }
        Ok(Self {
            sd,
            attrs: SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: sd,
                bInheritHandle: 0,
            },
        })
    }

    /// Pointer for `create_with_security_attributes_raw`; valid while `self` lives.
    pub fn as_raw(&self) -> *mut c_void {
        (&raw const self.attrs).cast_mut().cast()
    }

    /// The descriptor in SDDL form (tests check it).
    pub fn to_sddl(&self) -> io::Result<String> {
        use windows_sys::Win32::Security::Authorization::ConvertSecurityDescriptorToStringSecurityDescriptorW;
        // DACL_SECURITY_INFORMATION = 4, SDDL_REVISION_1 = 1
        // SAFETY: `self.sd` is valid; the output string is LocalAlloc'd and freed here.
        unsafe {
            let mut s: *mut u16 = std::ptr::null_mut();
            if ConvertSecurityDescriptorToStringSecurityDescriptorW(
                self.sd,
                1,
                4,
                &mut s,
                std::ptr::null_mut(),
            ) == 0
            {
                return Err(last());
            }
            let mut n = 0;
            while *s.add(n) != 0 {
                n += 1;
            }
            let out = String::from_utf16_lossy(std::slice::from_raw_parts(s, n));
            LocalFree(s.cast());
            Ok(out)
        }
    }
}

impl Drop for PipeSecurity {
    fn drop(&mut self) {
        // SAFETY: allocated by ConvertStringSecurityDescriptorToSecurityDescriptorW.
        unsafe { LocalFree(self.sd) };
    }
}

fn pid_user_sid(pid: u32) -> io::Result<Vec<u8>> {
    // SAFETY: the process handle is closed right after the token query.
    unsafe {
        let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if p.is_null() {
            return Err(last());
        }
        let r = token_user_sid(p);
        CloseHandle(p);
        r
    }
}

/// User SID of the process at the other end of a server-side pipe handle.
pub fn client_sid(pipe: HANDLE) -> io::Result<Vec<u8>> {
    let mut pid = 0u32;
    // SAFETY: `pipe` is a live pipe handle owned by the caller.
    if unsafe { GetNamedPipeClientProcessId(pipe, &mut pid) } == 0 {
        return Err(last());
    }
    pid_user_sid(pid)
}

/// User SID of the process serving a client-side pipe handle (detects a squatted pipe name).
pub fn server_sid(pipe: HANDLE) -> io::Result<Vec<u8>> {
    let mut pid = 0u32;
    // SAFETY: as above.
    if unsafe { GetNamedPipeServerProcessId(pipe, &mut pid) } == 0 {
        return Err(last());
    }
    pid_user_sid(pid)
}
