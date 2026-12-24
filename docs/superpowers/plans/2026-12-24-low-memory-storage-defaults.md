# Low-memory storage defaults Implementation Plan

> **For agentic workers:** Implement inline under the explicit worker rule prohibiting subagents. Use the required Superpowers workflows, with RED→GREEN tests.

**Goal:** Provide conservative device-derived cache and write settings in core without changing desktop defaults.

**Architecture:** A portable `DeviceResourceProfile` receives total RAM and current free storage as plain byte counts. It computes four limits and applies them to caller-owned `VolumeConfig` values, sharing one `RamBudget` across configs created from the same profile.

**Tech Stack:** Rust, `telefs-core`, existing Tokio and standard library types; no new dependency or OS probe.

**Spec:** `docs/superpowers/specs/2026-12-24-low-memory-storage-defaults-design.md`

## Global Constraints

- Keep `VolumeConfig::default()` behavior unchanged.
- Core performs no OS probing; callers provide resource readings.
- Dirty data is never silently evicted or dropped.
- Every new behavior has a test watched failing before implementation.
- Use `D:\Claude\tmp\telefs` for Cargo home, target, and temporary files.
- Run one Cargo command at a time, only with RAM use at or below 90% and more than 10 GB free on D:.
- Commit in English with exactly one `Co-authored-by: Codex <codex@openai.com>` trailer.
- Push only `rust/20-lowmem` with `[skip ci]`; no PR, merge, tag, release, or publication.

## Review Focus

- Zero RAM or storage must produce safe zero cache/staging limits and bounded part/concurrency values.
- Large `u64` resource readings must saturate without overflow.
- The Galaxy A02 class snapshot must produce the documented conservative values.
- Reapplying a profile must share the same RAM budget across volume configs.
- Desktop defaults and unrelated caller-selected config fields must remain unchanged.

---

### Task 1: Add the device resource profile

**Files:**
- Create: `crates/core/tests/device_defaults.rs`
- Modify: `crates/core/src/volume.rs`
- Design: `docs/superpowers/specs/2026-12-24-low-memory-storage-defaults-design.md`

**Interfaces:**
- Produce `DeviceResourceProfile::from_snapshot(total_memory_bytes: u64, free_storage_bytes: u64) -> DeviceResourceProfile`.
- Produce public `cache_limit`, `staging_limit`, `part_size`, and `max_remote_concurrency` fields.
- Produce `DeviceResourceProfile::apply_to(&self, config: &mut VolumeConfig)`; it enables memory staging and clones the profile's shared `RamBudget` into each config.

- [ ] Write integration tests for Galaxy A02 values, reduced and zero resources, `u64::MAX` caps, shared budget behavior, and unchanged desktop defaults.
- [ ] Run `cargo test --locked -p telefs-core --test device_defaults`; expect compilation to fail because `DeviceResourceProfile` is not implemented yet.
- [ ] Add the smallest `DeviceResourceProfile` implementation in `crates/core/src/volume.rs` using the formulas in the spec.
- [ ] Run the focused integration test and then the complete core test suite; compare results with the tests' literal expectations.
- [ ] Run `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, and `cargo build --release`, one Cargo command at a time, after the required RAM and disk preflight.
- [ ] Review the diff and regression coverage, commit the coherent change with `[skip ci]` and the Codex trailer, then push only `HEAD` to `origin/rust/20-lowmem`.
