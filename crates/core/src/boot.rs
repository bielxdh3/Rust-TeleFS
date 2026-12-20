//! Comparing OS boot identities. Data that was written but never fsynced survives a crash of
//! the app (it is in the OS page cache) but not necessarily a power loss or OS crash, so
//! recovery must know whether the machine restarted since the volume was last open.
//!
//! The core does not call OS APIs: the application obtains the current boot id (see the
//! `telefs-boot` crate) and passes it in `VolumeConfig::boot_id`.

/// Same boot? Ids are compared exactly, except numeric ids (boot time in ms, as on Windows
/// where it is derived from the uptime) which may drift by a couple of minutes.
pub fn same_boot(a: &str, b: &str) -> bool {
    match (a.parse::<i64>(), b.parse::<i64>()) {
        (Ok(x), Ok(y)) => (x - y).abs() < 120_000,
        _ => a == b,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_boot_tolerates_clock_drift_only_for_numeric_ids() {
        assert!(same_boot("abc", "abc"));
        assert!(!same_boot("abc", "abd"));
        assert!(same_boot("1000000", "1060000"));
        assert!(!same_boot("1000000", "9000000"));
    }

    #[test]
    fn the_core_has_no_windows_only_dependency() {
        // AGENTS.md: core compiles and tests on any OS and calls no OS-specific API.
        let manifest = include_str!("../Cargo.toml");
        assert!(!manifest.contains("windows-sys") && !manifest.contains("windows_sys"));
        assert!(!manifest.contains("cfg(windows)"));
    }
}
