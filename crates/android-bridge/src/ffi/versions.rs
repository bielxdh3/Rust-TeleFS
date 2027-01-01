//! The UniFFI side of [`crate::versions`].

use super::{Drive, Node, Result};
use crate::facade;
use telefs_core::storage::RemoteStorage;
use telefs_core::volume::{VersionEntry, VersionRules};

/// An earlier content of a file.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct VersionItem {
    pub id: u64,
    /// The file's name and path when it had this content.
    pub name: String,
    pub path: String,
    pub size: u64,
    pub saved_ms: i64,
    /// Bytes more or fewer than the version before it; none for the first.
    pub change: Option<i64>,
}

impl From<VersionEntry> for VersionItem {
    fn from(v: VersionEntry) -> Self {
        Self {
            id: v.id,
            name: v.name,
            path: v.path,
            size: v.size,
            saved_ms: v.saved_ms,
            change: v.change,
        }
    }
}

/// When versions are kept. Off unless the person turns it on.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct VersionSettings {
    pub on: bool,
    /// 0: no limit.
    pub per_file: u32,
    pub minutes_apart: u32,
    /// 0: no limit.
    pub days: u32,
    pub max_bytes: Option<u64>,
    /// Folder ids; empty: the whole drive.
    pub folders: Vec<u64>,
    /// Extensions left out, without the dot.
    pub ignored: Vec<String>,
    pub count_renames: bool,
}

pub(super) trait VersionOps {
    fn version_rules(&self) -> Result<VersionSettings>;
    fn set_version_rules(&self, rules: VersionSettings) -> Result<()>;
    fn versions(&self, file: u64) -> Result<Vec<VersionItem>>;
    fn all_versions(&self) -> Result<Vec<VersionItem>>;
    fn restore_version(&self, version: u64) -> Result<Node>;
    fn delete_version(&self, version: u64) -> Result<()>;
}

impl<S: RemoteStorage> VersionOps for facade::Drive<S> {
    fn version_rules(&self) -> Result<VersionSettings> {
        let r = self.version_rules()?;
        Ok(VersionSettings {
            on: r.on,
            per_file: r.per_file,
            minutes_apart: r.minutes_apart,
            days: r.days,
            max_bytes: r.max_bytes,
            folders: r.folders,
            ignored: r.ignored.into_iter().collect(),
            count_renames: r.count_renames,
        })
    }

    fn set_version_rules(&self, r: VersionSettings) -> Result<()> {
        Ok(self.set_version_rules(&VersionRules {
            on: r.on,
            per_file: r.per_file,
            minutes_apart: r.minutes_apart,
            days: r.days,
            max_bytes: r.max_bytes,
            folders: r.folders,
            ignored: r.ignored.into_iter().collect(),
            count_renames: r.count_renames,
        })?)
    }

    fn versions(&self, file: u64) -> Result<Vec<VersionItem>> {
        Ok(self.versions(file)?.into_iter().map(Into::into).collect())
    }

    fn all_versions(&self) -> Result<Vec<VersionItem>> {
        Ok(self.all_versions()?.into_iter().map(Into::into).collect())
    }

    fn restore_version(&self, version: u64) -> Result<Node> {
        Ok(self.restore_version(version)?.into())
    }

    fn delete_version(&self, version: u64) -> Result<()> {
        Ok(self.delete_version(version)?)
    }
}

#[uniffi::export]
impl Drive {
    pub fn version_rules(&self) -> Result<VersionSettings> {
        self.0.version_rules()
    }

    pub fn set_version_rules(&self, rules: VersionSettings) -> Result<()> {
        self.0.set_version_rules(rules)
    }

    /// The versions of a file, newest first.
    pub fn versions(&self, file: u64) -> Result<Vec<VersionItem>> {
        self.0.versions(file)
    }

    /// Every version on the drive, newest first: shown beside the recycle bin.
    pub fn all_versions(&self) -> Result<Vec<VersionItem>> {
        self.0.all_versions()
    }

    /// Today's content becomes a version. `already_exists`: the file has changes still to upload.
    pub fn restore_version(&self, version: u64) -> Result<Node> {
        self.0.restore_version(version)
    }

    /// For good: ask the user first.
    pub fn delete_version(&self, version: u64) -> Result<()> {
        self.0.delete_version(version)
    }
}
