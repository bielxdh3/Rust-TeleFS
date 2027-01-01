//! Human-readable numbers for the UI.

/// Decimal numbers use a comma in Portuguese.
pub fn localized(text: &str) -> String {
    if crate::i18n::lang() == crate::i18n::Lang::PtBr {
        text.replace('.', ",")
    } else {
        text.to_owned()
    }
}

/// `1536` -> `"1.5 KB"`. Decimal units (what Explorer shows as "KB" is binary, but the
/// difference does not matter for status text; we keep one convention everywhere).
pub fn bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["KB", "MB", "GB", "TB", "PB"];
    if n < 1_000 {
        return format!("{n} B");
    }
    let mut v = n as f64 / 1_000.0;
    let mut unit = 0;
    while v >= 1_000.0 && unit < UNITS.len() - 1 {
        v /= 1_000.0;
        unit += 1;
    }
    localized(&format!("{v:.1} {}", UNITS[unit]))
}

/// Minutes after midnight as `"HH:MM"`.
pub fn time_of_day(minute: u16) -> String {
    format!("{:02}:{:02}", minute / 60, minute % 60)
}

/// `95` -> `"1 min 35 s"`.
pub fn duration_secs(s: u64) -> String {
    let (d, h, m) = (s / 86_400, s / 3_600 % 24, s / 60 % 60);
    if d > 0 {
        format!("{d} d {h} h")
    } else if s >= 3_600 {
        format!("{h} h {m} min")
    } else if s >= 60 {
        format!("{m} min {} s", s % 60)
    } else {
        format!("{s} s")
    }
}

/// Share of `used` in `limit`, clamped to `0.0..=1.0` (an empty limit reads as full when used).
pub fn ratio(used: u64, limit: u64) -> f32 {
    match (used, limit) {
        (0, _) => 0.0,
        (_, 0) => 1.0,
        _ => (used as f64 / limit as f64).min(1.0) as f32,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_pick_a_readable_unit() {
        assert_eq!(bytes(0), "0 B");
        assert_eq!(bytes(999), "999 B");
        assert_eq!(bytes(1_000), "1.0 KB");
        assert_eq!(bytes(1_536), "1.5 KB");
        assert_eq!(bytes(10_000_000_000), "10.0 GB");
        assert_eq!(bytes(2_097_152_000), "2.1 GB");
        assert_eq!(bytes(u64::MAX), "18446.7 PB");
    }

    #[test]
    fn a_date_is_written_the_way_the_language_writes_it() {
        let parts = (2026, 3, 5, 14, 7);
        assert_eq!(written(Lang::EnUs, parts), "2026-03-05 14:07");
        assert_eq!(written(Lang::PtBr, parts), "05/03/2026 14:07");
    }

    #[test]
    fn durations_are_short() {
        assert_eq!(duration_secs(0), "0 s");
        assert_eq!(duration_secs(59), "59 s");
        assert_eq!(duration_secs(95), "1 min 35 s");
        assert_eq!(duration_secs(3_600), "1 h 0 min");
        assert_eq!(duration_secs(90_061), "1 d 1 h");
    }

    #[test]
    fn ratio_is_clamped() {
        assert_eq!(ratio(0, 0), 0.0);
        assert_eq!(ratio(5, 0), 1.0);
        assert_eq!(ratio(5, 10), 0.5);
        assert_eq!(ratio(50, 10), 1.0);
    }
}
