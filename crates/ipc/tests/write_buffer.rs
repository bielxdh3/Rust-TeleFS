//! The RAM write buffer never exceeds 20% of the PC's memory, defaults to 1 GiB and replaces the
//! old 256 MiB default once.
use telefs_ipc::protocol::{DEFAULT_WRITE_BUFFER_MB, MAX_WRITE_BUFFER_MB, MIN_WRITE_BUFFER_MB};
use telefs_ipc::write_buffer::{default_mb, effective_mb, ram_cap_mb};

const GIB: u64 = 1 << 30;

#[test]
fn the_limits_are_one_gib_by_default_and_four_gib_at_most() {
    assert_eq!(DEFAULT_WRITE_BUFFER_MB, 1024);
    assert_eq!(MAX_WRITE_BUFFER_MB, 4096);
    assert_eq!(MIN_WRITE_BUFFER_MB, 8);
}

#[test]
fn a_four_gigabyte_pc_gets_about_819_mib() {
    assert_eq!(ram_cap_mb(Some(4 * GIB)), 819);
    assert_eq!(default_mb(819), 819);
}

#[test]
fn a_sixteen_gigabyte_pc_defaults_to_one_gib_and_allows_3_2_gib() {
    let cap = ram_cap_mb(Some(16 * GIB));
    assert_eq!(cap, 3276);
    assert_eq!(default_mb(cap), 1024);
}

#[test]
fn a_big_pc_is_held_to_four_gib() {
    assert_eq!(ram_cap_mb(Some(64 * GIB)), 4096);
}

#[test]
fn an_unknown_amount_of_memory_allows_only_the_default() {
    assert_eq!(ram_cap_mb(None), DEFAULT_WRITE_BUFFER_MB);
}

#[test]
fn a_tiny_pc_keeps_the_smallest_buffer() {
    assert_eq!(ram_cap_mb(Some(16 << 20)), MIN_WRITE_BUFFER_MB);
}

#[test]
fn the_old_default_moves_up_once_and_a_chosen_value_stays() {
    let cap = 3276;
    // not migrated yet: 256 was the old default
    assert_eq!(effective_mb(256, false, cap), 1024);
    // a value the user picked is kept
    assert_eq!(effective_mb(512, false, cap), 512);
    // already migrated: 256 is now a choice
    assert_eq!(effective_mb(256, true, cap), 256);
}

#[test]
fn the_cap_always_wins() {
    assert_eq!(effective_mb(4096, true, 819), 819);
    assert_eq!(effective_mb(256, false, 819), 819);
    assert_eq!(effective_mb(1, true, 3276), MIN_WRITE_BUFFER_MB);
}
