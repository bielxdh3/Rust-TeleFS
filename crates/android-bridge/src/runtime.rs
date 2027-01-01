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
pub(crate) fn run<T: Send + 'static, E: Send + 'static>(
    operation: impl Future<Output = Result<T, E>> + Send + 'static,
) -> impl Future<Output = Result<T, BridgeError>>
where
    BridgeError: From<E>,
{
    // boxed at once: the caller waits on a pointer, not on a copy of the whole operation
    let operation = Box::pin(operation);
    async move {
        match RUNTIME.spawn(operation).await {
            Ok(result) => Ok(result?),
            Err(error) if error.is_panic() => std::panic::resume_unwind(error.into_panic()),
            Err(_) => Err(ErrorCode::Cancelled.into()),
        }
    }
}

/// Like [`run`] for a synchronous caller, which may itself be on a Tokio thread.
pub(crate) fn wait<T: Send>(operation: impl Future<Output = T> + Send) -> T {
    std::thread::scope(|scope| {
        let waiting = scope.spawn(|| RUNTIME.block_on(operation));
        match waiting.join() {
            Ok(result) => result,
            Err(panic) => std::panic::resume_unwind(panic),
        }
    })
}

/// Cancels the calls it was given to, and only those. Once cancelled it stays cancelled.
#[derive(Clone, Default)]
pub struct Cancellation(CancellationToken, CancellationToken);

impl Cancellation {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.cancel();
    }

    pub fn pause(&self) {
        self.1.cancel();
        self.0.cancel();
    }

    pub(crate) fn pause_token(&self) -> CancellationToken {
        self.1.clone()
    }

    pub(crate) fn token(&self) -> CancellationToken {
        self.0.clone()
    }
}
