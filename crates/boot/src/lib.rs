//! Platform probe for the identity of the current OS boot. `telefs-core` stays free of OS
//! APIs: the application calls [`current_boot_id`] and passes the result in
//! `VolumeConfig::boot_id`. Without it the core cannot tell a reboot from a process restart
//! and trusts unflushed data after a power loss.

/// A string that is stable during one boot and differs between boots, if the OS tells us.
/// Compare two ids with `telefs_core::boot::same_boot` (numeric ids may drift slightly).
pub fn current_boot_id() -> Option<String> {
    imp::boot_id()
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
    /// Boot time in milliseconds since the Unix epoch, derived from the uptime.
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
    fn the_boot_id_is_stable_within_a_boot() {
        if let (Some(a), Some(b)) = (current_boot_id(), current_boot_id()) {
            match (a.parse::<i64>(), b.parse::<i64>()) {
                (Ok(x), Ok(y)) => assert!((x - y).abs() < 120_000, "{a} vs {b}"),
                _ => assert_eq!(a, b),
            }
        }
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn the_os_provides_an_id() {
        assert!(current_boot_id().is_some_and(|id| !id.is_empty()));
    }
}
