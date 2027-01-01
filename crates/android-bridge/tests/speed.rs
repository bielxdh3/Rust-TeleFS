use std::sync::Arc;
use telefs_android_bridge::drives::storage_config;
use telefs_android_bridge::speed::set_speed_limits;
use telefs_core::volume::VolumeConfig;

#[test]
fn every_drive_waits_on_the_limits_the_app_sets() {
    let first = storage_config(&VolumeConfig::default()).speed_limits;
    let second = storage_config(&VolumeConfig::default()).speed_limits;
    let (first, second) = (first.unwrap(), second.unwrap());
    assert!(Arc::ptr_eq(&first, &second));
    assert_eq!(first.upload.bytes_per_sec(), 0, "off by default");

    set_speed_limits(1_000, 2_000);

    assert_eq!(first.upload.bytes_per_sec(), 1_000);
    assert_eq!(first.download.bytes_per_sec(), 2_000);
}
