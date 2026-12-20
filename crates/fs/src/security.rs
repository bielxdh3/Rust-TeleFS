//! Fixed security descriptor: owned by the current user, full access for that user,
//! SYSTEM and Administrators. Built once per mount.

use std::ffi::c_void;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
};
use windows_sys::Win32::Security::{
    GetSecurityDescriptorLength, GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// String form (`S-1-5-21-...`) of the SID of the current process token.
fn current_user_sid() -> Option<String> {
    // SAFETY: standard token query; every buffer is sized from the first GetTokenInformation call
    // and every OS allocation is released.
    unsafe {
        let mut tok: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok) == 0 {
            return None;
        }
        let mut need = 0u32;
        GetTokenInformation(tok, TokenUser, std::ptr::null_mut(), 0, &mut need);
        let mut buf = vec![0u64; (need as usize).div_ceil(8).max(1)];
        let ok = GetTokenInformation(tok, TokenUser, buf.as_mut_ptr().cast(), need, &mut need);
        CloseHandle(tok);
        if ok == 0 {
            return None;
        }
        let user = &*(buf.as_ptr().cast::<TOKEN_USER>());
        let mut s: *mut u16 = std::ptr::null_mut();
        if ConvertSidToStringSidW(user.User.Sid, &mut s) == 0 {
            return None;
        }
        let mut n = 0;
        while *s.add(n) != 0 {
            n += 1;
        }
        let out = String::from_utf16_lossy(std::slice::from_raw_parts(s, n));
        LocalFree(s.cast());
        Some(out)
    }
}

/// Self-relative security descriptor bytes.
pub fn volume_descriptor() -> Result<Vec<u8>, String> {
    let sid = current_user_sid().ok_or("cannot read the current user SID")?;
    let sddl = format!("O:{sid}G:{sid}D:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;FA;;;{sid})");
    let w = winfsp_sys::wide(&sddl);
    let mut p: *mut c_void = std::ptr::null_mut();
    // SAFETY: valid NUL-terminated SDDL; on success `p` is a LocalAlloc'd self-relative descriptor.
    unsafe {
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            w.as_ptr(),
            1,
            &mut p,
            std::ptr::null_mut(),
        ) == 0
        {
            return Err(format!("invalid SDDL {sddl}"));
        }
        let len = GetSecurityDescriptorLength(p) as usize;
        let v = std::slice::from_raw_parts(p.cast::<u8>(), len).to_vec();
        LocalFree(p);
        Ok(v)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn descriptor_is_built_for_the_current_user() {
        let sd = super::volume_descriptor().unwrap();
        assert!(sd.len() > 20);
        assert_eq!(sd[0], 1, "revision");
    }
}
