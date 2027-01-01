//! Per-user directory layout. The root defaults to `%APPDATA%\TeleFS` (or the data folder next
//! to the exe of a portable copy) and is overridable (`--data-dir`, `TELEFS_DATA_DIR`) so tests
//! use temp dirs.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Paths {
    root: PathBuf,
}

impl Paths {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// `override_dir` (flag) wins; otherwise the shared rule of [`telefs_ipc::data_dir`]
    /// (`TELEFS_DATA_DIR`, a portable marker next to the exe, then `%APPDATA%\TeleFS`).
    pub fn resolve(override_dir: Option<PathBuf>) -> Option<Self> {
        override_dir
            .or_else(telefs_ipc::data_dir::resolve)
            .map(Self::new)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn drives_file(&self) -> PathBuf {
        self.root.join("drives.json")
    }

    pub fn ui_settings_file(&self) -> PathBuf {
        self.root.join("ui-settings.json")
    }

    pub fn speed_limits_file(&self) -> PathBuf {
        self.root.join("speed-limits.json")
    }

    pub fn imported_chats_file(&self) -> PathBuf {
        self.root.join("imported-chats.json")
    }

    pub fn drive_dir(&self, id: &str) -> PathBuf {
        self.root.join("drives").join(id)
    }

    /// The drive's volume folder; an older release keeps using its own.
    pub fn volume_dir(&self, id: &str) -> PathBuf {
        telefs_core::upgrade::volume_dir(&self.drive_dir(id))
    }

    pub fn secrets_dir(&self) -> PathBuf {
        self.root.join("secrets")
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.root.join("logs")
    }

    pub fn tmp_dir(&self) -> PathBuf {
        self.root.join("tmp")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_dir_wins_and_layout_is_stable() {
        let p = Paths::resolve(Some(PathBuf::from("X/agent"))).unwrap();
        assert_eq!(p.root(), Path::new("X/agent"));
        assert_eq!(
            p.drive_dir("d1"),
            Path::new("X/agent").join("drives").join("d1")
        );
        assert_eq!(p.drives_file(), Path::new("X/agent").join("drives.json"));
        assert_eq!(
            p.ui_settings_file(),
            Path::new("X/agent").join("ui-settings.json")
        );
    }
}
