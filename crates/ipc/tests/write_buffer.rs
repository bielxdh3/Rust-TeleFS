//! Each drive has its own RAM write buffer: 1 GiB by default, scaled so that the defaults together
//! stay within 20% of the PC's memory, and whatever the user chooses up to the physical memory.
use telefs_ipc::protocol::{DEFAULT_WRITE_BUFFER_MB, MAX_WRITE_BUFFER_MB, MIN_WRITE_BUFFER_MB};
use telefs_ipc::write_buffer::{default_mb, drive_buffer_mb, effective_mb, ram_cap_mb, warning_mb};

const GIB: u64 = 1 << 30;

#[test]
fn the_limits_are_one_gib_by_default_and_the_memory_at_most() {
    assert_eq!(DEFAULT_WRITE_BUFFER_MB, 1024);
    assert_eq!(MAX_WRITE_BUFFER_MB, u16::MAX);
    assert_eq!(MIN_WRITE_BUFFER_MB, 8);
}

#[test]
fn a_four_gigabyte_pc_gets_about_819_mib() {
    let cap = ram_cap_mb(Some(4 * GIB));
    assert_eq!(cap, 4096);
    assert_eq!(warning_mb(cap), 819);
    assert_eq!(default_mb(cap, 1), 819);
}

#[test]
fn a_sixteen_gigabyte_pc_defaults_to_one_gib_and_allows_all_of_its_memory() {
    let cap = ram_cap_mb(Some(16 * GIB));
    assert_eq!(cap, 16384);
    assert_eq!(warning_mb(cap), 3276);
    assert_eq!(default_mb(cap, 1), 1024);
    assert_eq!(default_mb(cap, 3), 1024);
}

#[test]
fn the_defaults_together_never_pass_20_percent() {
    for (ram, drives) in [(4, 2), (8, 3), (16, 4), (16, 10), (32, 7)] {
        let cap = ram_cap_mb(Some(ram * GIB));
        let each = drive_buffer_mb(None, DEFAULT_WRITE_BUFFER_MB, cap, drives);
        assert!(
            usize::from(each) * drives <= usize::from(warning_mb(cap)),
            "{drives} drives of {each} MiB on {ram} GiB"
        );
    }
    let cap = ram_cap_mb(Some(8 * GIB));
    assert_eq!(drive_buffer_mb(None, 1024, cap, 2), 819);
    // a single drive's default saved by the app is still automatic
    assert_eq!(drive_buffer_mb(None, default_mb(cap, 1), cap, 4), 409);
}

#[test]
fn a_chosen_value_is_kept_above_20_percent_and_above_4_gib() {
    let cap = ram_cap_mb(Some(32 * GIB));
    assert_eq!(drive_buffer_mb(Some(20_000), 1024, cap, 3), 20_000);
    assert_eq!(drive_buffer_mb(None, 8192, cap, 3), 8192);
    assert_eq!(drive_buffer_mb(Some(40_000), 1024, cap, 1), cap);
    assert_eq!(drive_buffer_mb(Some(1), 1024, cap, 1), MIN_WRITE_BUFFER_MB);
}

#[test]
fn an_unknown_amount_of_memory_allows_only_the_default() {
    assert_eq!(ram_cap_mb(None), DEFAULT_WRITE_BUFFER_MB);
    assert_eq!(default_mb(ram_cap_mb(None), 1), DEFAULT_WRITE_BUFFER_MB);
}

#[test]
fn a_tiny_pc_keeps_the_smallest_buffer() {
    assert_eq!(ram_cap_mb(Some(16 << 20)), 16);
    assert_eq!(ram_cap_mb(Some(1 << 20)), MIN_WRITE_BUFFER_MB);
}

#[test]
fn the_old_default_moves_up_once_and_a_chosen_value_stays() {
    let cap = 16384;
    // not migrated yet: 256 was the old default
    assert_eq!(effective_mb(256, false, cap), 1024);
    // a value the user picked is kept
    assert_eq!(effective_mb(512, false, cap), 512);
    // already migrated: 256 is now a choice
    assert_eq!(effective_mb(256, true, cap), 256);
}

#[test]
fn only_the_memory_of_the_pc_bounds_a_saved_value() {
    assert_eq!(effective_mb(8192, true, 4096), 4096);
    assert_eq!(effective_mb(8192, true, 16384), 8192);
    assert_eq!(effective_mb(256, false, 4096), 819);
    assert_eq!(effective_mb(1, true, 16384), MIN_WRITE_BUFFER_MB);
}
