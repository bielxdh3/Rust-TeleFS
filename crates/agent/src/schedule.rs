//! "Daily at HH:MM" catalog sync. The task asks "has the latest scheduled time passed since the
//! last run?", so a run missed while the PC was off or asleep happens as soon as it is back.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

const DAY: i64 = 24 * 3600;

/// The most recent time, at or before `now` (Unix seconds), at which the local clock showed
/// `minute_of_day`. `offset` is local time minus UTC, in seconds.
pub fn latest_occurrence(now: i64, offset: i64, minute_of_day: u16) -> i64 {
    let local = now + offset;
    let today = local.div_euclid(DAY) * DAY + i64::from(minute_of_day) * 60;
    let latest = if today <= local { today } else { today - DAY };
    latest - offset
}

/// The local calendar day (days since 1970) of that occurrence. A run is recorded by day, so the
/// hour repeated when daylight saving ends does not run it again.
pub fn latest_occurrence_day(now: i64, offset: i64, minute_of_day: u16) -> i64 {
    (latest_occurrence(now, offset, minute_of_day) + offset).div_euclid(DAY)
}

/// `(Unix seconds, local offset in seconds)`; tests substitute their own.
#[derive(Clone)]
pub struct Clock(Arc<dyn Fn() -> (i64, i64) + Send + Sync>);

impl Clock {
    pub fn new(now: impl Fn() -> (i64, i64) + Send + Sync + 'static) -> Self {
        Self(Arc::new(now))
    }

    pub fn now(&self) -> (i64, i64) {
        (self.0)()
    }
}

impl Default for Clock {
    fn default() -> Self {
        Self::new(|| {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs() as i64);
            (now, local_offset())
        })
    }
}

impl std::fmt::Debug for Clock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Clock")
    }
}

#[cfg(windows)]
fn local_offset() -> i64 {
    use windows_sys::Win32::Foundation::SYSTEMTIME;
    use windows_sys::Win32::System::SystemInformation::{GetLocalTime, GetSystemTime};

    // SAFETY: SYSTEMTIME is plain integers, and both calls only write into the given struct.
    let (local, utc) = unsafe {
        let (mut local, mut utc): (SYSTEMTIME, SYSTEMTIME) =
            (std::mem::zeroed(), std::mem::zeroed());
        GetLocalTime(&mut local);
        GetSystemTime(&mut utc);
        (local, utc)
    };
    let minutes = |t: SYSTEMTIME| i64::from(t.wHour) * 60 + i64::from(t.wMinute);
    let mut offset = minutes(local) - minutes(utc);
    if local.wDay != utc.wDay {
        // the local date is one ahead (positive offsets) or one behind
        offset += if (local.wYear, local.wMonth, local.wDay) > (utc.wYear, utc.wMonth, utc.wDay) {
            24 * 60
        } else {
            -24 * 60
        };
    }
    offset * 60
}

#[cfg(not(windows))]
fn local_offset() -> i64 {
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_latest_occurrence_follows_the_local_clock() {
        let at = 3 * 60; // 03:00
        let h = 3600;
        assert_eq!(latest_occurrence(DAY + 3 * h, 0, at), DAY + 3 * h);
        assert_eq!(latest_occurrence(DAY + 3 * h - 1, 0, at), 3 * h);
        // UTC-3: local 03:00 is 06:00 UTC
        assert_eq!(latest_occurrence(DAY + 7 * h, -3 * h, at), DAY + 6 * h);
        assert_eq!(latest_occurrence(DAY + 5 * h, -3 * h, at), 6 * h);
    }
}
