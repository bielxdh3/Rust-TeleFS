//! Platform probe for the identity of the current OS boot. `telefs-core` stays free of OS
//! APIs: the application calls [`current_boot_id`] and passes the result in
//! `VolumeConfig::boot_id`. Without it the core cannot tell a reboot from a process restart
//! and trusts unflushed data after a power loss.

/// A string that is stable during one boot and differs between boots, if the OS tells us.
/// Compare two ids with `telefs_core::boot::same_boot` (numeric ids may drift slightly).
pub fn current_boot_id() -> Option<String> {
    imp::boot_id()
}

/// Picks the boot identity on Android: the kernel's boot id when the app could read it, else
/// `Settings.Global.BOOT_COUNT`, which only Java code can read and so is passed in by the app.
/// The count is prefixed because [`current_boot_id`] ids that are bare numbers are compared with
/// a clock drift tolerance. A change of source between runs reads as a reboot, the safe side.
pub fn android_boot_id(kernel: Option<&str>, boot_count: Option<u32>) -> Option<String> {
    match kernel.map(str::trim).filter(|id| !id.is_empty()) {
        Some(id) => Some(id.to_owned()),
        None => boot_count.map(|count| format!("boot:{count}")),
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
mod imp {
    pub fn kernel_boot_id() -> Option<String> {
        let id = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
        Some(id.trim().to_owned())
    }

    #[cfg(target_os = "linux")]
    pub use kernel_boot_id as boot_id;

    #[cfg(target_os = "android")]
    pub fn boot_id() -> Option<String> {
        super::android_boot_id(kernel_boot_id().as_deref(), None)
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

#[cfg(not(any(target_os = "linux", target_os = "android", windows)))]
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

    #[test]
    fn android_prefers_the_kernel_boot_id() {
        assert_eq!(
            android_boot_id(Some("3f0c-a1\n"), Some(12)),
            Some("3f0c-a1".to_owned())
        );
    }

    #[test]
    fn android_falls_back_to_the_boot_count_when_the_kernel_id_is_unusable() {
        for kernel in [None, Some(""), Some(" \n")] {
            assert_eq!(
                android_boot_id(kernel, Some(12)),
                Some("boot:12".to_owned())
            );
        }
        assert_eq!(android_boot_id(None, None), None);
    }

    /// `same_boot` tolerates a drift of 120000 between numeric ids (Windows boot time), so a
    /// bare boot count would make every reboot look like the same boot.
    #[test]
    fn android_boot_counts_are_never_compared_as_numbers() {
        let id = android_boot_id(None, Some(12)).unwrap();
        assert!(id.parse::<i64>().is_err(), "{id}");
    }

    /// Compile-time check, run by the Android job (`cargo test --no-run`): Android must build the
    /// module that reads the kernel id, not the "no id" fallback.
    #[cfg(target_os = "android")]
    #[test]
    fn android_reads_the_kernel_boot_id() {
        let _ = imp::kernel_boot_id();
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn the_os_provides_an_id() {
        assert!(current_boot_id().is_some_and(|id| !id.is_empty()));
    }
}
