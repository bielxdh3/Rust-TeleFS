//! Copying whole files between a drive and the phone.

use crate::error::{BridgeError, ErrorCode};
use crate::facade::Drive;
use crate::runtime::Cancellation;
use std::fs::File;
use std::path::Path;
use std::sync::Arc;
use telefs_core::catalog::{Node, NodeId};
use telefs_core::storage::RemoteStorage;

/// Called as a copy goes on with `(bytes done, size of the file)`.
pub type Progress = Arc<dyn Fn(u64, u64) + Send + Sync>;

type Result<T> = std::result::Result<T, BridgeError>;

impl<S: RemoteStorage> Drive<S> {
    pub async fn import_file(
        &self,
        _source: File,
        _parent: NodeId,
        _name: &str,
        _progress: Progress,
        _cancel: &Cancellation,
    ) -> Result<Node> {
        Err(ErrorCode::Io.into())
    }

    pub async fn export_file(
        &self,
        _id: NodeId,
        _dest: File,
        _progress: Progress,
        _cancel: &Cancellation,
    ) -> Result<()> {
        Err(ErrorCode::Io.into())
    }

    pub async fn export_path(
        &self,
        _id: NodeId,
        _dest: &Path,
        _progress: Progress,
        _cancel: &Cancellation,
    ) -> Result<()> {
        Err(ErrorCode::Io.into())
    }
}
