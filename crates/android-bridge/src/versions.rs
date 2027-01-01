//! Earlier versions of files, as the app asks for them.

use crate::error::BridgeError;
use crate::facade::Drive;
use telefs_core::catalog::{Node, NodeId};
use telefs_core::storage::RemoteStorage;
use telefs_core::volume::{VersionEntry, VersionRules};

type Result<T> = std::result::Result<T, BridgeError>;

impl<S: RemoteStorage> Drive<S> {
    pub fn version_rules(&self) -> Result<VersionRules> {
        Ok(self.volume.version_rules()?)
    }

    pub fn set_version_rules(&self, rules: &VersionRules) -> Result<()> {
        self.writable()?;
        Ok(self.volume.set_version_rules(rules)?)
    }

    /// The versions of the file `id`, newest first.
    pub fn versions(&self, id: NodeId) -> Result<Vec<VersionEntry>> {
        Ok(self.volume.versions(id)?)
    }

    /// Every version on the drive, newest first.
    pub fn all_versions(&self) -> Result<Vec<VersionEntry>> {
        Ok(self.volume.all_versions()?)
    }

    /// Give a file the content of a version again; today's content becomes a version.
    pub fn restore_version(&self, id: NodeId) -> Result<Node> {
        self.writable()?;
        Ok(self.volume.restore_version(id)?)
    }

    /// Delete one version for good.
    pub fn delete_version(&self, id: NodeId) -> Result<()> {
        self.writable()?;
        Ok(self.volume.delete_version(id)?)
    }

    /// Delete the versions the limits no longer allow at `now_ms`.
    pub fn expire_versions(&self, now_ms: i64) -> Result<u64> {
        self.writable()?;
        Ok(self.volume.expire_versions(now_ms)?)
    }
}
