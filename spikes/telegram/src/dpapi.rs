//! DPAPI wrapper (CryptProtectData / CryptUnprotectData) for the encrypted session blob.
//! Bound to the current Windows user; `entropy` adds an app-specific secret.

use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};

fn blob(d: &[u8]) -> CRYPT_INTEGER_BLOB {
    CRYPT_INTEGER_BLOB { cbData: d.len() as u32, pbData: d.as_ptr() as *mut u8 }
}

fn take(out: CRYPT_INTEGER_BLOB) -> Vec<u8> {
    // SAFETY: on success DPAPI returns a LocalAlloc'd buffer of cbData bytes; we copy then free it.
    unsafe {
        let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(out.pbData.cast());
        v
    }
}

pub fn protect(data: &[u8], entropy: &[u8]) -> Result<Vec<u8>, u32> {
    let (i, e) = (blob(data), blob(entropy));
    let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: null_mut() };
    // SAFETY: blobs point into live slices for the duration of the call.
    let ok = unsafe { CryptProtectData(&i, null(), &e, null(), null(), CRYPTPROTECT_UI_FORBIDDEN, &mut out) };
    if ok == 0 { Err(unsafe { windows_sys::Win32::Foundation::GetLastError() }) } else { Ok(take(out)) }
}

pub fn unprotect(data: &[u8], entropy: &[u8]) -> Result<Vec<u8>, u32> {
    let (i, e) = (blob(data), blob(entropy));
    let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: null_mut() };
    // SAFETY: as above.
    let ok = unsafe { CryptUnprotectData(&i, null_mut(), &e, null(), null(), CRYPTPROTECT_UI_FORBIDDEN, &mut out) };
    if ok == 0 { Err(unsafe { windows_sys::Win32::Foundation::GetLastError() }) } else { Ok(take(out)) }
}
