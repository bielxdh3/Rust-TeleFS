//! The bridge's runtime and the app's way to cancel one call.

use crate::error::{BridgeError, ErrorCode};
use std::future::Future;
use std::sync::LazyLock;
use tokio::runtime::{Builder, Runtime};
use tokio_util::sync::CancellationToken;

/// One per process, owned by the bridge: the app's executor is not Tokio's.
static RUNTIME: LazyLock<Runtime> = LazyLock::new(|| {
    Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("telefs-bridge")
        .enable_all()
        .build()
        .expect("the bridge runtime starts")
});

/// Run a core or Telegram operation on the bridge's runtime and wait for it from any executor.
pub(crate) async fn run<T: Send + 'static, E: Send + 'static>(
    operation: impl Future<Output = Result<T, E>> + Send + 'static,
) -> Result<T, BridgeError>
where
    BridgeError: From<E>,
{
    match RUNTIME.spawn(operation).await {
        Ok(result) => Ok(result?),
        Err(error) if error.is_panic() => std::panic::resume_unwind(error.into_panic()),
        Err(_) => Err(ErrorCode::Cancelled.into()),
    }
}

/// Cancels the calls it was given to, and only those. Once cancelled it stays cancelled.
#[derive(Clone, Default)]
pub struct Cancellation(CancellationToken);

impl Cancellation {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.cancel();
    }

    pub(crate) fn token(&self) -> CancellationToken {
        self.0.clone()
    }
}
