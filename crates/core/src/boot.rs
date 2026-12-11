//! Identity of the current OS boot. Data that was written but never fsynced survives a crash
//! of the app (it is in the OS page cache) but not necessarily a power loss or OS crash, so
//! recovery must know whether the machine restarted since the volume was last open.

/// A string that is stable during one boot and differs between boots, if the OS tells us.
pub fn current_boot_id() -> Option<String> {
    imp::boot_id()
}

/// Same boot? Ids are compared exactly, except numeric ids (boot time in ms, as on Windows
/// where it is derived from the uptime) which may drift by a couple of minutes.
pub fn same_boot(a: &str, b: &str) -> bool {
    match (a.parse::<i64>(), b.parse::<i64>()) {
        (Ok(x), Ok(y)) => (x - y).abs() < 120_000,
        _ => a == b,
    }
}

#[cfg(target_os = "linux")]
mod imp {
    pub fn boot_id() -> Option<String> {
        let id = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
        Some(id.trim().to_owned())
    }
}

#[cfg(windows)]
mod imp {
    pub fn boot_id() -> Option<String> {
        // SAFETY: GetTickCount64 has no preconditions.
        let uptime_ms = unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() };
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_millis() as i64;
        Some((now_ms - uptime_ms as i64).to_string())
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
mod imp {
    pub fn boot_id() -> Option<String> {
        None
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
    fn the_current_boot_is_the_same_boot_as_a_moment_ago() {
        if let (Some(a), Some(b)) = (current_boot_id(), current_boot_id()) {
            assert!(same_boot(&a, &b));
        }
    }
}
