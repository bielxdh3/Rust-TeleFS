//! Speed limits chosen by the person: one pace for each direction, shared by every drive.

/// One direction's pace. A rate of 0 is no limit.
#[derive(Debug, Default)]
pub struct RateLimiter {}

impl RateLimiter {
    pub fn set_bytes_per_sec(&self, _rate: u64) {}

    /// Wait until `bytes` may be moved.
    pub async fn take(&self, _bytes: u64) {}
}

#[derive(Debug, Default)]
pub struct SpeedLimits {
    pub upload: RateLimiter,
    pub download: RateLimiter,
}
