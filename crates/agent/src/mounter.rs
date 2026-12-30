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
    matches!(std::fs::metadata(format!(r"\\?\{volume}\")),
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

    /// What a folder drive leaves behind after a power loss.
    #[cfg(windows)]
    #[test]
    fn a_junction_to_a_volume_that_is_gone_is_removed() {
        let base = tempfile::tempdir().unwrap();
        let folder = base.path().join("montagem");
        junction(
            &folder,
            r"\\?\Volume{00000000-1111-2222-3333-444444444444}\",
        );
        prepare_directory_mount_point(folder.to_str().unwrap()).unwrap();
        assert!(std::fs::symlink_metadata(&folder).is_err(), "link kept");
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
