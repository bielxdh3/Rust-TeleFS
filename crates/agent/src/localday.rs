//! Where "Confirmed today" begins.

const DAY_MS: i64 = 86_400_000;

/// The start of the day `now_ms` falls in, in unix milliseconds.
pub(crate) fn day_start_ms(now_ms: i64) -> i64 {
    start_of_day(now_ms, offset_ms)
}

/// `offset_at` gives how far local time is ahead of UTC at a unix time, in milliseconds.
fn start_of_day(now_ms: i64, offset_at: impl Fn(i64) -> i64) -> i64 {
    let local = (now_ms + offset_at(now_ms)).div_euclid(DAY_MS) * DAY_MS;
    // the offset at midnight, not the one now: the clock may have changed in between
    local - offset_at(local - offset_at(now_ms))
}

#[cfg(windows)]
fn offset_ms(utc_ms: i64) -> i64 {
    offset_in(None, utc_ms)
}

/// The agent only ships for Windows.
#[cfg(not(windows))]
fn offset_ms(_utc_ms: i64) -> i64 {
    0
}

/// The offset of `zone` (none: the PC's own) at `utc_ms`; zero if Windows cannot tell.
#[cfg(windows)]
fn offset_in(
    zone: Option<&windows_sys::Win32::System::Time::TIME_ZONE_INFORMATION>,
    utc_ms: i64,
) -> i64 {
    use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows_sys::Win32::System::Time::{
        FileTimeToSystemTime, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTime,
    };

    /// From 1601, where Windows counts from, to 1970.
    const EPOCH_MS: i64 = 11_644_473_600_000;
    const TICKS_PER_MS: i64 = 10_000;

    let ticks = utc_ms.saturating_add(EPOCH_MS).saturating_mul(TICKS_PER_MS) as u64;
    let utc = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let mut local = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let mut utc_parts = SYSTEMTIME::default();
    let mut local_parts = SYSTEMTIME::default();
    let zone = zone.map_or(std::ptr::null(), std::ptr::from_ref);
    // SAFETY: every pointer is to a live value of the right type; a null `zone` is allowed.
    let converted = unsafe {
        FileTimeToSystemTime(&utc, &mut utc_parts) != 0
            && SystemTimeToTzSpecificLocalTime(zone, &utc_parts, &mut local_parts) != 0
            && SystemTimeToFileTime(&local_parts, &mut local) != 0
    };
    if !converted {
        return 0;
    }
    let local_ticks = (u64::from(local.dwHighDateTime) << 32) | u64::from(local.dwLowDateTime);
    // SYSTEMTIME stops at milliseconds, and so does `utc_ms`
    local_ticks as i64 / TICKS_PER_MS - EPOCH_MS - utc_ms
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR_MS: i64 = 3_600_000;

    #[test]
    fn the_day_begins_at_local_midnight() {
        let brazil = |_| -3 * HOUR_MS;
        // day 100 in UTC-3 runs from 03:00 UTC to 03:00 UTC of day 101
        let midnight = 100 * DAY_MS + 3 * HOUR_MS;
        for now in [
            midnight,
            100 * DAY_MS + 20 * HOUR_MS,
            101 * DAY_MS + HOUR_MS,
        ] {
            assert_eq!(start_of_day(now, brazil), midnight);
        }
        assert_eq!(start_of_day(midnight - 1, brazil), midnight - DAY_MS);
        // ahead of UTC the local day begins on the UTC day before
        assert_eq!(
            start_of_day(100 * DAY_MS, |_| 9 * HOUR_MS),
            100 * DAY_MS - 9 * HOUR_MS
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_gives_the_offset_of_a_zone() {
        use windows_sys::Win32::System::Time::TIME_ZONE_INFORMATION;
        // Brasilia: three hours behind UTC, no daylight saving. A bias is UTC minus local.
        let brazil = TIME_ZONE_INFORMATION {
            Bias: 180,
            ..Default::default()
        };
        // 2026-12-30T21:00:00.123Z
        assert_eq!(offset_in(Some(&brazil), 1_798_664_400_123), -3 * HOUR_MS);
    }

    #[test]
    fn a_clock_change_after_midnight_keeps_that_days_midnight() {
        // the clock goes from UTC-4 to UTC-3 at 06:00 UTC of day 100
        let offset = |at| {
            if at < 100 * DAY_MS + 6 * HOUR_MS {
                -4 * HOUR_MS
            } else {
                -3 * HOUR_MS
            }
        };
        assert_eq!(
            start_of_day(100 * DAY_MS + 12 * HOUR_MS, offset),
            100 * DAY_MS + 4 * HOUR_MS
        );
    }
}
