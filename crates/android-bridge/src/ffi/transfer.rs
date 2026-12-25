//! The UniFFI side of [`crate::transfer`].

use super::{Cancellation, Drive, Node, Result};
use crate::error::ErrorCode;
use std::sync::Arc;

/// A file of the phone: a path, or the descriptor of a content URI. Rust owns the descriptor
/// from the call on (Kotlin passes `ParcelFileDescriptor.detachFd()`) and closes it.
#[derive(uniffi::Enum)]
pub enum LocalFile {
    Path { path: String },
    Descriptor { fd: i32 },
}

/// Called off the main thread as a copy goes on.
#[uniffi::export(with_foreign)]
pub trait TransferProgress: Send + Sync {
    fn on_progress(&self, done: u64, total: u64);
}

#[uniffi::export]
impl Drive {
    pub async fn import_file(
        &self,
        _source: LocalFile,
        _parent: u64,
        _name: String,
        _progress: Arc<dyn TransferProgress>,
        _cancel: Arc<Cancellation>,
    ) -> Result<Node> {
        Err(crate::error::BridgeError::from(ErrorCode::Io).into())
    }

    pub async fn export_file(
        &self,
        _id: u64,
        _dest: LocalFile,
        _progress: Arc<dyn TransferProgress>,
        _cancel: Arc<Cancellation>,
    ) -> Result<()> {
        Err(crate::error::BridgeError::from(ErrorCode::Io).into())
    }
}
