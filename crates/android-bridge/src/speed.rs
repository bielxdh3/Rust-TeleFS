//! The app's speed limits: one value for every drive.

use std::sync::{Arc, LazyLock};
use telefs_telegram::limiter::SpeedLimits;

static LIMITS: LazyLock<Arc<SpeedLimits>> = LazyLock::new(Arc::default);

/// What every drive's storage waits on.
pub(crate) fn limits() -> Arc<SpeedLimits> {
    LIMITS.clone()
}

/// Bytes per second each way; 0 is no limit. Takes effect at once, and is set again by the app
/// at each start.
#[uniffi::export]
pub fn set_speed_limits(upload: u64, download: u64) {
    LIMITS.upload.set_bytes_per_sec(upload);
    LIMITS.download.set_bytes_per_sec(download);
}
