//! Platform side of the sparse cache files. `telefs-core` stays free of OS APIs: the
//! application builds a [`PlatformFiles`] and passes it in `VolumeConfig::sparse`.
//!
//! On NTFS a file that is not marked sparse reserves clusters for every gap (a 100 GB
//! `set_len` reserves 100 GB) and cannot give a range back; marking it sparse and zeroing a
//! range with `FSCTL_SET_ZERO_DATA` fixes both. Linux and Android leave gaps unallocated by
//! themselves and give a range back with `fallocate`. Other platforms fall back to plain files.

use std::fs::File;
use std::io;
use telefs_core::cache::SparseFiles;

/// The best sparse-file support this platform offers.
#[derive(Debug, Clone, Copy, Default)]
pub struct PlatformFiles;

/// Ready to put in `VolumeConfig::sparse`.
pub fn platform() -> std::sync::Arc<dyn SparseFiles> {
    std::sync::Arc::new(PlatformFiles)
}

impl SparseFiles for PlatformFiles {
    fn mark_sparse(&self, f: &File) -> io::Result<()> {
        imp::mark_sparse(f)
    }

    fn punch_hole(&self, f: &File, off: u64, len: u64) -> io::Result<bool> {
        if len == 0 {
            return Ok(true);
        }
        imp::punch_hole(f, off, len)
    }

    fn allocated_size(&self, f: &File) -> io::Result<Option<u64>> {
        imp::allocated_size(f)
    }

    fn set_compressed(&self, f: &File, on: bool) -> io::Result<()> {
        imp::set_compressed(f, on)
    }
}

#[cfg(windows)]
mod imp {
    use std::fs::File;
    use std::io;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_STANDARD_INFO, FileStandardInfo, GetFileInformationByHandleEx,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;
    use windows_sys::Win32::System::Ioctl::{
        FILE_ZERO_DATA_INFORMATION, FSCTL_SET_COMPRESSION, FSCTL_SET_SPARSE, FSCTL_SET_ZERO_DATA,
    };

    /// NTFS compression: offsets and contents stay as they are for every reader and writer.
    pub fn set_compressed(f: &File, on: bool) -> io::Result<()> {
        // COMPRESSION_FORMAT_DEFAULT or COMPRESSION_FORMAT_NONE
        let format = u16::from(on);
        let mut returned = 0u32;
        // SAFETY: `format` outlives the call and its size is passed exactly.
        let ok = unsafe {
            DeviceIoControl(
                f.as_raw_handle(),
                FSCTL_SET_COMPRESSION,
                (&raw const format).cast(),
                size_of::<u16>() as u32,
                std::ptr::null_mut(),
                0,
                &mut returned,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub fn mark_sparse(f: &File) -> io::Result<()> {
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
        Ok(())
    }

    pub fn punch_hole(f: &File, off: u64, len: u64) -> io::Result<bool> {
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

    pub fn allocated_size(f: &File) -> io::Result<Option<u64>> {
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
}

#[cfg(any(target_os = "linux", target_os = "android"))]
mod imp {
    use std::fs::File;
    use std::io;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::MetadataExt;

    pub fn mark_sparse(_f: &File) -> io::Result<()> {
        Ok(())
    }

    pub fn set_compressed(_f: &File, _on: bool) -> io::Result<()> {
        Ok(())
    }

    pub fn punch_hole(f: &File, off: u64, len: u64) -> io::Result<bool> {
        off.checked_add(len)
            .filter(|e| *e <= i64::MAX as u64)
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        // The 64-bit call: `off_t` is 32 bits wide on armv7.
        // SAFETY: the descriptor is valid for the lifetime of `f`; no pointers are passed.
        let result = unsafe {
            libc::fallocate64(
                f.as_raw_fd(),
                libc::FALLOC_FL_PUNCH_HOLE | libc::FALLOC_FL_KEEP_SIZE,
                off as i64,
                len as i64,
            )
        };
        if result == 0 {
            return Ok(true);
        }
        let error = io::Error::last_os_error();
        match error.raw_os_error() {
            // the file system cannot punch holes: the file stays plain
            Some(libc::EOPNOTSUPP) => Ok(false),
            _ => Err(error),
        }
    }

    pub fn allocated_size(f: &File) -> io::Result<Option<u64>> {
        // `st_blocks` counts 512-byte units whatever the file system block size is.
        Ok(Some(f.metadata()?.blocks() * 512))
    }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "android")))]
mod imp {
    use std::fs::File;
    use std::io;

    pub fn mark_sparse(_f: &File) -> io::Result<()> {
        Ok(())
    }

    pub fn set_compressed(_f: &File, _on: bool) -> io::Result<()> {
        Ok(())
    }

    pub fn punch_hole(_f: &File, _off: u64, _len: u64) -> io::Result<bool> {
        Ok(false)
    }

    pub fn allocated_size(_f: &File) -> io::Result<Option<u64>> {
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Seek, SeekFrom, Write};

    #[test]
    fn a_sparse_file_reserves_nothing_for_gaps_and_punching_gives_space_back() {
        let dir = tempfile::tempdir().unwrap();
        let mut f = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(dir.path().join("s"))
            .unwrap();
        let files = PlatformFiles;
        files.mark_sparse(&f).unwrap();
        f.set_len(64 << 20).unwrap();
        f.seek(SeekFrom::Start(32 << 20)).unwrap();
        f.write_all(&[7u8; 1 << 20]).unwrap();
        let Some(used) = files.allocated_size(&f).unwrap() else {
            return; // this platform cannot report it
        };
        assert!(used < 4 << 20, "sparse file reserved {used} bytes");
        if files.punch_hole(&f, 32 << 20, 1 << 20).unwrap() {
            assert!(files.allocated_size(&f).unwrap().unwrap() < 1 << 20);
        }
        assert_eq!(f.metadata().unwrap().len(), 64 << 20);
    }

    #[cfg(windows)]
    #[test]
    fn ntfs_compression_saves_space_and_the_file_reads_the_same() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("c");
        let data = vec![7u8; 4 << 20];
        std::fs::write(&path, &data).unwrap();
        let f = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        let files = PlatformFiles;
        files.set_compressed(&f, true).unwrap();
        f.sync_all().unwrap();
        let used = files.allocated_size(&f).unwrap().unwrap();
        assert!(used < 2 << 20, "still {used} bytes on disk");
        assert_eq!(std::fs::read(&path).unwrap(), data);
        files.set_compressed(&f, false).unwrap();
        f.sync_all().unwrap();
        assert!(files.allocated_size(&f).unwrap().unwrap() >= 4 << 20);
        assert_eq!(std::fs::read(&path).unwrap(), data);
    }

    /// Android keeps staged and cached blocks in these files: released ones must stop using disk.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[test]
    fn linux_and_android_give_punched_space_back() {
        let dir = tempfile::tempdir().unwrap();
        let mut f = std::fs::File::create(dir.path().join("s")).unwrap();
        f.write_all(&vec![7u8; 4 << 20]).unwrap();
        f.sync_all().unwrap();
        let files = PlatformFiles;
        assert!(files.punch_hole(&f, 1 << 20, 2 << 20).unwrap());
        let used = files.allocated_size(&f).unwrap().expect("allocated size");
        assert!(used < 3 << 20, "{used} bytes still allocated");
        assert_eq!(f.metadata().unwrap().len(), 4 << 20);
    }
}
