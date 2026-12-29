use std::sync::Arc;
use std::time::Duration;
use telefs_core::volume::{DeviceResourceProfile, VolumeConfig};

const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;

#[test]
fn galaxy_a02_resources_apply_conservative_shared_defaults() {
    let profile = DeviceResourceProfile::from_snapshot(2 * GIB, 32 * GIB);

    assert_eq!(profile.cache_limit, 2 * GIB);
    assert_eq!(profile.staging_limit, 128 * MIB);
    assert_eq!(profile.part_size, 32 * MIB);
    assert_eq!(profile.max_remote_concurrency, 4);

    let mut first = VolumeConfig {
        read_cache: false,
        disk_free_reserve_percent: 17,
        stall_timeout: Duration::from_secs(7),
        ..VolumeConfig::default()
    };
    profile.apply_to(&mut first);

    let mut second = VolumeConfig::default();
    profile.apply_to(&mut second);

    assert_eq!(first.cache_limit, 2 * GIB);
    assert_eq!(first.staging_limit, Some(128 * MIB));
    assert!(first.memory_staging);
    assert_eq!(first.part_size, 32 * MIB);
    assert_eq!(first.max_remote_concurrency, 4);
    assert!(!first.read_cache);
    assert_eq!(first.disk_free_reserve_percent, 17);
    assert_eq!(first.stall_timeout, Duration::from_secs(7));
    assert!(Arc::ptr_eq(
        first.ram_budget.as_ref().unwrap(),
        second.ram_budget.as_ref().unwrap()
    ));
    assert_eq!(
        first.ram_budget.as_ref().unwrap().staging_limit(),
        128 * MIB
    );
}

#[test]
fn low_memory_and_storage_reduce_all_derived_limits() {
    let profile = DeviceResourceProfile::from_snapshot(2 * GIB, 512 * MIB);

    assert_eq!(profile.cache_limit, 128 * MIB);
    assert_eq!(profile.staging_limit, 16 * MIB);
    assert_eq!(profile.part_size, 32 * MIB);
    assert_eq!(profile.max_remote_concurrency, 2);
}

#[test]
fn low_memory_caps_staging_when_storage_is_plentiful() {
    let profile = DeviceResourceProfile::from_snapshot(512 * MIB, 32 * GIB);

    assert_eq!(profile.cache_limit, 2 * GIB);
    assert_eq!(profile.staging_limit, 32 * MIB);
    assert_eq!(profile.part_size, 32 * MIB);
    assert_eq!(profile.max_remote_concurrency, 2);
}

#[test]
fn zero_resources_keep_zero_budgets_and_safe_upload_floor() {
    let profile = DeviceResourceProfile::from_snapshot(0, 0);

    assert_eq!(profile.cache_limit, 0);
    assert_eq!(profile.staging_limit, 0);
    assert_eq!(profile.part_size, 32 * MIB);
    assert_eq!(profile.max_remote_concurrency, 1);
}

#[test]
fn large_resource_values_saturate_at_mobile_caps() {
    let profile = DeviceResourceProfile::from_snapshot(u64::MAX, u64::MAX);

    assert_eq!(profile.cache_limit, 2 * GIB);
    assert_eq!(profile.staging_limit, 128 * MIB);
    assert_eq!(profile.part_size, 32 * MIB);
    assert_eq!(profile.max_remote_concurrency, 4);
}

#[test]
fn desktop_volume_defaults_remain_unchanged() {
    let config = VolumeConfig::default();

    assert_eq!(config.cache_limit, 10 * GIB);
    assert_eq!(config.staging_limit, None);
    assert!(!config.memory_staging);
    assert_eq!(config.part_size, 32 * MIB);
    assert_eq!(config.max_remote_concurrency, 8);
    assert!(config.ram_budget.is_none());
}
