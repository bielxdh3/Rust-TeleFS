//! Mounting is behind a trait so the agent is tested without a driver. The production
//! implementation wraps `telefs_fs::Mount` (this process only serves; it never does I/O on its
//! own volume).

use std::time::Duration;
use telefs_core::storage::RemoteStorage;
use telefs_core::volume::Volume;
use telefs_ipc::protocol::DriveOptions;

pub trait MountHandle: Send {
    /// The mount point in use (`*:` resolved to a letter).
    fn mount_point(&self) -> String;
    /// Stop serving; waits up to `timeout` for open handles. Returns whether all were closed.
    fn unmount(&mut self, timeout: Duration) -> bool;
    /// Changes the drive size Windows is told, while mounted.
    fn set_capacity(&mut self, bytes: u64);
}

pub trait Mounter<S: RemoteStorage>: Send + Sync + 'static {
    fn mount(
        &self,
        volume: Volume<S>,
        options: &DriveOptions,
    ) -> Result<Box<dyn MountHandle>, String>;
}

/// WinFsp creates the directory mount point itself and fails with `STATUS_OBJECT_NAME_COLLISION`
/// (0xC0000035) when the folder already exists. People naturally create the folder first, so an
/// existing EMPTY folder is removed here and recreated by WinFsp. A folder with content, or a
/// file, is refused with a plain explanation. Drive letters (`X:`, `*:`) are left alone.
///
/// A power loss leaves the folder as a junction to a volume that no longer exists; only that kind
/// of link is removed. `remove_dir` removes the link itself, never what is behind it.
pub fn prepare_directory_mount_point(mount_point: &str) -> Result<(), String> {
    let path = std::path::Path::new(mount_point);
    if mount_point.ends_with(':') && mount_point.len() <= 2 {
        return Ok(());
    }
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!(
            "cannot inspect the mount folder {mount_point}: {e}"
        )),
        Ok(meta) if meta.file_type().is_symlink() => {
            if !is_dead_volume_link(path) {
                return Err(format!(
                    "the mount point {mount_point} is a link to another place; choose an empty folder"
                ));
            }
            std::fs::remove_dir(path).map_err(|e| {
                format!("cannot remove the old link in the mount folder {mount_point}: {e}")
            })
        }
        Ok(meta) if !meta.is_dir() => Err(format!(
            "the mount point {mount_point} is a file, not a folder"
        )),
        Ok(_) => std::fs::remove_dir(path).map_err(|_| {
            format!("the mount folder {mount_point} is not empty; choose an empty folder")
        }),
    }
}

/// Whether `path` links to a volume (`Volume{guid}`) that is not there any more. Anything that
/// cannot be told apart from a live target counts as alive.
///
/// WinFsp links a folder drive to `\Device\Volume{guid}\`, a name the mount manager never learns,
/// so a device path is asked for as it is.
fn is_dead_volume_link(path: &std::path::Path) -> bool {
    let Ok(target) = std::fs::read_link(path) else {
        return false;
    };
    let target = target.to_string_lossy();
    let Some(volume) = target
        .find("Volume{")
        .and_then(|start| target[start..].split_inclusive('}').next())
    else {
        return false;
    };
    let probe = if target.starts_with(r"\Device\") {
        format!(r"\\?\GLOBALROOT{target}")
    } else {
        format!(r"\\?\{volume}\")
    };
    matches!(std::fs::metadata(probe),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound)
}

#[cfg(windows)]
pub use win::WinFspMounter;

#[cfg(windows)]
mod win {
    use super::*;
    use telefs_fs::{Mount, MountOptions};

    fn mount_options(options: &DriveOptions) -> MountOptions {
        MountOptions {
            mount_point: options.mount_point.clone(),
            label: options.label.clone(),
            capacity: options.size_bytes,
            ..Default::default()
        }
    }

    /// Production mounter: WinFsp through `telefs-fs`.
    pub struct WinFspMounter;

    struct Handle<S: RemoteStorage>(Mount<S>);

    impl<S: RemoteStorage> MountHandle for Handle<S> {
        fn mount_point(&self) -> String {
            self.0.mount_point().to_owned()
        }

        fn unmount(&mut self, _timeout: Duration) -> bool {
            self.0.unmount().drained
        }

        fn set_capacity(&mut self, bytes: u64) {
            self.0.set_capacity(bytes);
        }
    }

    impl<S: RemoteStorage> Mounter<S> for WinFspMounter {
        fn mount(
            &self,
            volume: Volume<S>,
            options: &DriveOptions,
        ) -> Result<Box<dyn MountHandle>, String> {
            let opts = mount_options(options);
            prepare_directory_mount_point(&options.mount_point)?;
            let m = Mount::start(volume, None, opts).map_err(|e| e.to_string())?;
            Ok(Box::new(Handle(m)))
        }
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn windows_is_told_the_size_saved_with_the_drive() {
            let options: super::DriveOptions = serde_json::from_str(
                r#"{"mount_point":"T:","label":"L","cache_limit":10000000000,"auto_mount":true,"size_bytes":5497558138880}"#,
            )
            .unwrap();
            assert_eq!(super::mount_options(&options).capacity, 5 << 40);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::prepare_directory_mount_point;

    #[test]
    fn an_existing_empty_folder_is_released_for_the_mount() {
        let base = tempfile::tempdir().unwrap();
        let folder = base.path().join("montagem");
        std::fs::create_dir(&folder).unwrap();
        prepare_directory_mount_point(folder.to_str().unwrap()).unwrap();
        assert!(
            !folder.exists(),
            "WinFsp needs the mount point not to exist"
        );
    }

    #[test]
    fn a_missing_folder_is_left_alone() {
        let base = tempfile::tempdir().unwrap();
        let folder = base.path().join("nova");
        prepare_directory_mount_point(folder.to_str().unwrap()).unwrap();
        assert!(!folder.exists());
    }

    #[test]
    fn a_folder_with_content_is_refused_and_kept() {
        let base = tempfile::tempdir().unwrap();
        let folder = base.path().join("cheia");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("a.txt"), b"x").unwrap();
        let error = prepare_directory_mount_point(folder.to_str().unwrap()).unwrap_err();
        assert!(error.contains("not empty"), "{error}");
        assert!(folder.join("a.txt").exists());
    }

    #[test]
    fn a_file_is_refused() {
        let base = tempfile::tempdir().unwrap();
        let file = base.path().join("arquivo");
        std::fs::write(&file, b"x").unwrap();
        assert!(prepare_directory_mount_point(file.to_str().unwrap()).is_err());
        assert!(file.exists());
    }

    /// `mklink /J` needs no administrator rights.
    #[cfg(windows)]
    fn junction(link: &std::path::Path, target: &str) {
        let status = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .status()
            .unwrap();
        assert!(status.success(), "mklink /J {target}");
        std::fs::symlink_metadata(link).expect("the junction exists");
    }

    /// `mklink` only takes Win32 paths, and refuses a volume that does not exist, so the reparse
    /// point is written directly.
    #[cfg(windows)]
    fn junction_raw(link: &std::path::Path, target: &str) {
        use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        };
        use windows_sys::Win32::System::IO::DeviceIoControl;
        const FSCTL_SET_REPARSE_POINT: u32 = 0x0009_00A4;
        const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;

        let target: Vec<u16> = target.encode_utf16().collect();
        let bytes = (target.len() * 2) as u16;
        let mut data = IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes().to_vec();
        // Data length, reserved, then offset and length of the substitute and print names.
        for field in [bytes + 12, 0, 0, bytes, bytes + 2, 0] {
            data.extend(field.to_le_bytes());
        }
        for unit in target.into_iter().chain([0, 0]) {
            data.extend(unit.to_le_bytes());
        }
        std::fs::create_dir(link).unwrap();
        let dir = std::fs::OpenOptions::new()
            .write(true)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(link)
            .unwrap();
        let mut returned = 0;
        // SAFETY: an open directory handle and an input buffer of the stated length.
        let ok = unsafe {
            DeviceIoControl(
                dir.as_raw_handle().cast(),
                FSCTL_SET_REPARSE_POINT,
                data.as_ptr().cast(),
                data.len() as u32,
                std::ptr::null_mut(),
                0,
                &mut returned,
                std::ptr::null_mut(),
            )
        };
        assert_ne!(ok, 0, "{}", std::io::Error::last_os_error());
    }

    /// What a folder drive leaves behind after a power loss.
    #[cfg(windows)]
    #[test]
    fn a_junction_to_a_volume_that_is_gone_is_removed() {
        let base = tempfile::tempdir().unwrap();
        let folder = base.path().join("montagem");
        junction_raw(
            &folder,
            r"\??\Volume{00000000-1111-2222-3333-444444444444}\",
        );
        prepare_directory_mount_point(folder.to_str().unwrap()).unwrap();
        assert!(std::fs::symlink_metadata(&folder).is_err(), "link kept");
    }

    /// WinFsp links a folder drive to its device name, not to a mount manager volume.
    #[cfg(windows)]
    #[test]
    fn a_junction_to_a_device_that_is_gone_is_removed() {
        let base = tempfile::tempdir().unwrap();
        let folder = base.path().join("montagem");
        junction_raw(
            &folder,
            r"\Device\Volume{00000000-1111-2222-3333-444444444444}\",
        );
        prepare_directory_mount_point(folder.to_str().unwrap()).unwrap();
        assert!(std::fs::symlink_metadata(&folder).is_err(), "link kept");
    }

    /// A running WinFsp drive: its device path answers, but the mount manager does not know its
    /// name. A folder called like a volume, reached through `\Device\`, is the same to the probe.
    #[cfg(windows)]
    #[test]
    fn a_junction_to_a_live_device_is_refused_and_kept() {
        use windows_sys::Win32::Storage::FileSystem::QueryDosDeviceW;

        let base = tempfile::tempdir().unwrap();
        let live = base
            .path()
            .join("Volume{11111111-2222-3333-4444-555555555555}");
        std::fs::create_dir(&live).unwrap();
        let (drive, rest) = live.to_str().unwrap().split_at(2);
        let drive: Vec<u16> = drive.encode_utf16().chain([0]).collect();
        let mut device = [0u16; 260];
        // SAFETY: a NUL terminated name and a buffer of the stated length.
        let len = unsafe { QueryDosDeviceW(drive.as_ptr(), device.as_mut_ptr(), 260) };
        assert_ne!(len, 0, "{}", std::io::Error::last_os_error());
        let end = device.iter().position(|&unit| unit == 0).unwrap();
        let target = format!(r"{}{rest}\", String::from_utf16_lossy(&device[..end]));
        assert!(target.starts_with(r"\Device\"), "{target}");
        std::fs::metadata(format!(r"\\?\GLOBALROOT{target}")).expect("the device path answers");

        let folder = base.path().join("montagem");
        junction_raw(&folder, &target);
        let result = prepare_directory_mount_point(folder.to_str().unwrap());
        let kept = std::fs::symlink_metadata(&folder).is_ok();
        // Unlink before the temp folder is cleaned up.
        let _ = std::fs::remove_dir(&folder);
        assert!(kept, "link removed");
        let error = result.unwrap_err();
        assert!(error.contains("is a link"), "{error}");
    }

    #[cfg(windows)]
    #[test]
    fn a_junction_to_a_real_folder_is_refused_and_kept() {
        let base = tempfile::tempdir().unwrap();
        let target = base.path().join("destino");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join("a.txt"), b"x").unwrap();
        let folder = base.path().join("atalho");
        junction(&folder, target.to_str().unwrap());
        let error = prepare_directory_mount_point(folder.to_str().unwrap()).unwrap_err();
        assert!(error.contains("is a link"), "{error}");
        assert!(std::fs::symlink_metadata(&folder).is_ok(), "link removed");
        assert!(target.join("a.txt").exists());
    }

    #[cfg(windows)]
    #[test]
    fn a_junction_to_a_live_volume_is_refused_and_kept() {
        let base = tempfile::tempdir().unwrap();
        // The GUID name of the volume holding the temp folder.
        let root: std::path::PathBuf = base.path().components().take(2).collect();
        let output = std::process::Command::new("mountvol")
            .arg(&root)
            .arg("/L")
            .output()
            .unwrap();
        let volume = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        assert!(volume.starts_with(r"\\?\Volume{"), "{volume}");
        let folder = base.path().join("volume");
        junction(&folder, &volume);
        let error = prepare_directory_mount_point(folder.to_str().unwrap()).unwrap_err();
        assert!(error.contains("is a link"), "{error}");
        let kept = std::fs::symlink_metadata(&folder).is_ok();
        // Unlink before the temp folder is cleaned up.
        let _ = std::fs::remove_dir(&folder);
        assert!(kept, "link removed");
    }

    #[test]
    fn drive_letters_are_not_touched() {
        for point in ["X:", "*:", "t:"] {
            prepare_directory_mount_point(point).unwrap();
        }
    }
}
