//! The speed limits the person chose: one for sending and one for downloading, for all drives
//! together. Rates are in bytes per second; screens show MB/s.

use serde::{Deserialize, Serialize};

/// 0.1 MB/s, about one 512 KiB chunk every five seconds: less is a typing mistake.
pub const MIN_SPEED_LIMIT: u64 = 100_000;
/// 10 000 MB/s, far above any connection: more is a typing mistake.
pub const MAX_SPEED_LIMIT: u64 = 10_000_000_000;

/// One direction. The rate is kept while the switch is off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeedLimit {
    pub on: bool,
    pub bytes_per_sec: u64,
}

impl Default for SpeedLimit {
    fn default() -> Self {
        Self {
            on: false,
            bytes_per_sec: 1_000_000,
        }
    }
}

impl SpeedLimit {
    /// The rate to hold transfers to; 0 is no limit.
    pub fn rate(self) -> u64 {
        if self.on { self.bytes_per_sec } else { 0 }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeedSettings {
    pub upload: SpeedLimit,
    pub download: SpeedLimit,
}

impl SpeedSettings {
    /// Both rates must be usable, switched on or not: one switched off is kept for later.
    pub fn validate(self) -> Result<(), String> {
        let usable = MIN_SPEED_LIMIT..=MAX_SPEED_LIMIT;
        if [self.upload, self.download]
            .iter()
            .filter(|limit| limit.on)
            .all(|limit| usable.contains(&limit.bytes_per_sec))
        {
            Ok(())
        } else {
            Err("A speed limit must be between 0.1 and 10000 MB/s.".into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::RequestBody;

    fn with(bytes_per_sec: u64, on: bool) -> SpeedSettings {
        let limit = SpeedLimit { on, bytes_per_sec };
        SpeedSettings {
            upload: SpeedLimit::default(),
            download: limit,
        }
    }

    #[test]
    fn limits_are_off_until_chosen() {
        let limits = SpeedSettings::default();
        assert_eq!((limits.upload.rate(), limits.download.rate()), (0, 0));
        let chosen = SpeedLimit {
            on: true,
            bytes_per_sec: 2_500_000,
        };
        assert_eq!(chosen.rate(), 2_500_000);
    }

    #[test]
    fn zero_and_absurd_rates_are_refused_even_while_switched_off() {
        for on in [false, true] {
            for bad in [0, MIN_SPEED_LIMIT - 1, MAX_SPEED_LIMIT + 1, u64::MAX] {
                let body = RequestBody::SetSpeedLimits {
                    limits: with(bad, on),
                };
                assert!(body.validate().is_err(), "{bad} on={on}");
            }
            for good in [MIN_SPEED_LIMIT, MAX_SPEED_LIMIT] {
                let body = RequestBody::SetSpeedLimits {
                    limits: with(good, on),
                };
                assert!(body.validate().is_ok(), "{good} on={on}");
            }
        }
    }
}
