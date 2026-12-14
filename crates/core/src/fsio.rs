//! Positional file I/O that works on every OS and never touches the file cursor.

use std::fs::File;
use std::io;

#[cfg(unix)]
fn read_at(f: &File, buf: &mut [u8], off: u64) -> io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(f, buf, off)
}
#[cfg(windows)]
fn read_at(f: &File, buf: &mut [u8], off: u64) -> io::Result<usize> {
    std::os::windows::fs::FileExt::seek_read(f, buf, off)
}
#[cfg(unix)]
fn write_at(f: &File, buf: &[u8], off: u64) -> io::Result<usize> {
    std::os::unix::fs::FileExt::write_at(f, buf, off)
}
#[cfg(windows)]
fn write_at(f: &File, buf: &[u8], off: u64) -> io::Result<usize> {
    std::os::windows::fs::FileExt::seek_write(f, buf, off)
}

/// Fill `buf` from `off`; bytes past the physical end of a sparse file read as zeros.
pub fn read_into_zero_filled(f: &File, buf: &mut [u8], off: u64) -> io::Result<()> {
    let mut done = 0;
    while done < buf.len() {
        match read_at(f, &mut buf[done..], off + done as u64)? {
            0 => break,
            n => done += n,
        }
    }
    buf[done..].fill(0);
    Ok(())
}

pub fn read_zero_filled(f: &File, off: u64, len: usize) -> io::Result<Vec<u8>> {
    let mut buf = vec![0u8; len];
    read_into_zero_filled(f, &mut buf, off)?;
    Ok(buf)
}

pub fn write_all_at(f: &File, mut data: &[u8], mut off: u64) -> io::Result<()> {
    while !data.is_empty() {
        let n = write_at(f, data, off)?;
        if n == 0 {
            return Err(io::ErrorKind::WriteZero.into());
        }
        data = &data[n..];
        off += n as u64;
    }
    Ok(())
}

/// Make the file sparse, so that extending it or leaving gaps does not reserve disk space
/// (NTFS reserves clusters for gaps in files that are not marked sparse; other file systems
/// need nothing).
pub fn mark_sparse(f: &File) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::IO::DeviceIoControl;
        use windows_sys::Win32::System::Ioctl::FSCTL_SET_SPARSE;
        let mut returned = 0u32;
        // SAFETY: the handle is valid for the lifetime of `f`; no buffers are passed.
        let ok = unsafe {
            DeviceIoControl(
                f.as_raw_handle(),
                FSCTL_SET_SPARSE,
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
                0,
                &mut returned,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
    }
    #[cfg(not(windows))]
    let _ = f;
    Ok(())
}

/// Give the disk space of `[off, off + len)` back to the file system; the range reads as
/// zeros afterwards and the file keeps its length. Returns `false` when the platform cannot
/// do it (the data is then still on disk).
pub fn punch_hole(f: &File, off: u64, len: u64) -> io::Result<bool> {
    if len == 0 {
        return Ok(true);
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::IO::DeviceIoControl;
        use windows_sys::Win32::System::Ioctl::{FILE_ZERO_DATA_INFORMATION, FSCTL_SET_ZERO_DATA};
        let end = off
            .checked_add(len)
            .filter(|e| *e <= i64::MAX as u64)
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        let info = FILE_ZERO_DATA_INFORMATION {
            FileOffset: off as i64,
            BeyondFinalZero: end as i64,
        };
        let mut returned = 0u32;
        // SAFETY: `info` outlives the call and its size is passed exactly.
        let ok = unsafe {
            DeviceIoControl(
                f.as_raw_handle(),
                FSCTL_SET_ZERO_DATA,
                (&raw const info).cast(),
                size_of::<FILE_ZERO_DATA_INFORMATION>() as u32,
                std::ptr::null_mut(),
                0,
                &mut returned,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(true)
    }
    #[cfg(not(windows))]
    {
        let _ = (f, off);
        Ok(false)
    }
}

/// Disk space the file really occupies, if the platform can tell (diagnostics and tests).
pub fn allocated_size(f: &File) -> io::Result<Option<u64>> {
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_STANDARD_INFO, FileStandardInfo, GetFileInformationByHandleEx,
        };
        let mut info = FILE_STANDARD_INFO {
            AllocationSize: 0,
            EndOfFile: 0,
            NumberOfLinks: 0,
            DeletePending: 0,
            Directory: 0,
        };
        // SAFETY: `info` is a valid buffer of exactly the size passed.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                f.as_raw_handle(),
                FileStandardInfo,
                (&raw mut info).cast(),
                size_of::<FILE_STANDARD_INFO>() as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Some(info.AllocationSize.max(0) as u64))
    }
    #[cfg(not(windows))]
    {
        let _ = f;
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sparse_file_reserves_nothing_for_gaps_and_punching_gives_space_back() {
        let dir = tempfile::tempdir().unwrap();
        let f = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(dir.path().join("s"))
            .unwrap();
        mark_sparse(&f).unwrap();
        f.set_len(64 << 20).unwrap();
        write_all_at(&f, &[7u8; 1 << 20], 32 << 20).unwrap();
        let Some(used) = allocated_size(&f).unwrap() else {
            return; // this platform cannot report it
        };
        assert!(used < 4 << 20, "sparse file reserved {used} bytes");
        if punch_hole(&f, 32 << 20, 1 << 20).unwrap() {
            assert!(allocated_size(&f).unwrap().unwrap() < 1 << 20);
            assert_eq!(read_zero_filled(&f, 32 << 20, 16).unwrap(), vec![0; 16]);
        }
        assert_eq!(f.metadata().unwrap().len(), 64 << 20);
    }
}
