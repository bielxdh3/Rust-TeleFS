//! Earlier versions of files (docs/rust/VERSIONS.md).

use super::*;
use crate::catalog::{restore_version, version_target};

impl<S: RemoteStorage> Volume<S> {
    pub fn version_rules(&self) -> Result<VersionRules> {
        self.inner.catalog.version_rules()
    }

    pub fn set_version_rules(&self, rules: &VersionRules) -> Result<()> {
        self.inner.catalog.set_version_rules(rules)
    }

    /// The versions of the file `id`, newest first.
    pub fn versions(&self, id: NodeId) -> Result<Vec<VersionEntry>> {
        self.inner.catalog.versions(id)
    }

    /// Every version on the drive, newest first.
    pub fn all_versions(&self) -> Result<Vec<VersionEntry>> {
        self.inner.catalog.all_versions()
    }

    /// Up to `limit` of all the versions, newest first: those after the entry `after` names (when it
    /// was kept, and its id), or else from the one `skip` places down. With the count of all of
    /// them, and whether older ones follow.
    pub fn version_page(
        &self,
        after: Option<(i64, NodeId)>,
        skip: u64,
        limit: usize,
    ) -> Result<(Vec<VersionEntry>, u64, bool)> {
        self.inner.catalog.version_page(after, skip, limit)
    }

    /// Delete one version for good. Its messages go once nothing else uses them.
    pub fn delete_version(&self, id: NodeId) -> Result<()> {
        self.require_writable()?;
        self.inner.catalog.delete_version(id)
    }

    /// Delete the versions the limits no longer allow at `now_ms`.
    pub fn expire_versions(&self, now_ms: i64) -> Result<u64> {
        self.require_writable()?;
        self.inner.catalog.expire_versions(now_ms)
    }

    /// The folders that hold the versions, for listings that show them elsewhere.
    pub fn version_folders(&self) -> Result<Vec<NodeId>> {
        self.inner.catalog.version_folders()
    }

    /// Give the file of the version `id` that content again; what it holds now becomes a version.
    /// Refused (`AlreadyExists`) while it has changes not confirmed on the remote. Nothing is sent.
    pub fn restore_version(&self, id: NodeId) -> Result<Node> {
        self.require_writable()?;
        let target = self.inner.db.with(|c| version_target(c, id))?;
        let guard = target.map(|id| self.guard(id));
        // writers take this lock, so nothing changes between the check and the switch
        let mut state = guard.as_ref().map(|g| lock(g));
        let (node, changed) = self
            .inner
            .db
            .tx_durable(|c| restore_version(c, id, target))?;
        if changed {
            self.hook("version.restored");
            if let Some(state) = state.as_mut() {
                state.bump_all();
            }
            self.inner.cache.discard_file(node.id)?;
            self.cancel_node(node.id);
        }
        Ok(node)
    }
}
