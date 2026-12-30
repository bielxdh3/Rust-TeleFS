//! Where "Confirmed today" begins.

const DAY_MS: i64 = 86_400_000;

/// The start of the day `now_ms` falls in, in unix milliseconds.
pub(crate) fn day_start_ms(now_ms: i64) -> i64 {
    start_of_day(now_ms, |_| 0)
}

/// `offset_at` gives how far local time is ahead of UTC at a unix time, in milliseconds.
fn start_of_day(now_ms: i64, _offset_at: impl Fn(i64) -> i64) -> i64 {
    now_ms.div_euclid(DAY_MS) * DAY_MS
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
        for now in [midnight, 100 * DAY_MS + 20 * HOUR_MS, 101 * DAY_MS + HOUR_MS] {
            assert_eq!(start_of_day(now, brazil), midnight);
        }
        assert_eq!(start_of_day(midnight - 1, brazil), midnight - DAY_MS);
        // ahead of UTC the local day begins on the UTC day before
        assert_eq!(
            start_of_day(100 * DAY_MS, |_| 9 * HOUR_MS),
            100 * DAY_MS - 9 * HOUR_MS
        );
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
