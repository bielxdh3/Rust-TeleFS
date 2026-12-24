# Android 2.0 shared-core portability audit

**Scope:** `telefs-core`, `telefs-telegram`, their declared and locked dependencies, and their tests. This is a source and manifest audit only. The findings come from that source audit; build and test results are under "Verification".

## Findings

### Platform APIs and `cfg`

- `telefs-core` declares no Windows dependency. Its positional file I/O has Unix and Windows implementations (`crates/core/src/fsio.rs:6-20`), and Android is covered by the Unix branch. The workspace also has a test that rejects Windows-only core manifest entries (`crates/core/src/boot.rs:29-35`). No Linux/Android `cfg` gap was found in the audited core source.
- `telefs-telegram` declares `windows-sys` only under `target.'cfg(windows)'.dependencies` (`crates/telegram/Cargo.toml:38-39`). Its DPAPI module and export are likewise `cfg(windows)` (`crates/telegram/src/secrets.rs:143-153`). The cross-platform `SecretStore` interface and `MemorySecretStore` are available on all targets (`secrets.rs:18-69`), but there is no persistent Linux or Android implementation. Android still needs a secure implementation before it can persist a Telegram session or API credentials.
- The only Windows-specific production code found in these two crates is the DPAPI implementation and the Windows branch of `fsio`. No Windows-only API was found in the unconditional core or Telegram source.

### Paths, filenames, and local storage

- The virtual namespace deliberately keeps Windows-compatible rules on every host: both slash forms parse as separators, names use a 255 UTF-16-unit limit, reserved device names and Windows-forbidden characters are rejected, and keys compare names case-insensitively (`crates/core/src/path.rs:7-56`, `70-76`, `105-112`). Existing tests cover Unicode names, separators, reserved names, and the UTF-16 limit (`crates/core/src/path/tests.rs:11-99`). This constrains names that Linux or Android filesystems would otherwise allow, but preserves a shared cross-platform namespace.
- Core volume state is backed by ordinary local paths: `Volume::open` creates its root and opens `catalog.db` (`crates/core/src/volume.rs:591-623`); the cache uses standard directory and file operations and ASCII node-derived filenames (`crates/core/src/cache.rs:343-385`, `709-719`). An app-private Android directory is a suitable shape for this interface. A SAF URI is not.
- Import APIs currently require regular local files and directories. `import_file` opens a `Path` as `File` (`crates/core/src/volume/import.rs:116-150`); `import_dir` calls `read_dir` and converts each filename to UTF-8 (`import.rs:161-195`). Upload parts read by offset from cloned files (`import.rs:404-449`, `crates/core/src/fsio.rs:24-50`). A SAF provider may supply a pipe or non-seekable descriptor, so its URI or descriptor cannot be passed directly to these APIs. Android integration must stream through a compatible adapter or local staging path; choosing that boundary belongs with app integration.
- Directory import rejects non-UTF-8 host filenames with `InvalidName` (`import.rs:180-183`). SQLite catalog export also rejects a non-UTF-8 destination path (`crates/core/src/db.rs:167-177`). These are limitations for unusual Linux paths; ordinary Android app-private paths and Android document names represented as strings fit the current UTF-8 API.

### Dependencies and native build surface

- Core uses `blake3`, `rusqlite` with the workspace `bundled` feature, and `getrandom` (`crates/core/Cargo.toml:10-20`; workspace setting in `Cargo.toml:10-20`). The lockfile shows `blake3` depending on `cc` (`Cargo.lock:504-515`) and `rusqlite` resolving through `libsqlite3-sys` (`Cargo.lock:2270-2278`, `3540-3551`). Bundled SQLite therefore needs a working NDK C build for each Android ABI.
- Telegram enables the real `grammers` transport by default and pins its crates to 0.12.0 (`crates/telegram/Cargo.toml:10-18`, `33-36`). It also uses `zstd` (`telegram/Cargo.toml:32`), whose locked graph includes `zstd-sys` and `cc` (`Cargo.lock:5698-5723`). The locked grammers graph also includes `getrandom` 0.4.4 and `os_info` (`Cargo.lock:1737-1784`); the workspace uses `getrandom` 0.3.4 directly as well. These target-sensitive dependencies need an actual NDK check. The lockfile contains Windows crates for the whole workspace, but the audited Telegram direct Windows dependency is target-gated.
- No unconditional Windows-only dependency was found in the two audited crate graphs. Native dependency compatibility, including bundled SQLite, zstd, BLAKE3, Tokio/network support, and both `getrandom` versions, is not established by the lockfile alone.

### Tests

- Core tests and Telegram fake-transport tests are not Windows-gated and use temporary/local test data. The real-account `live_smoke` integration test is gated to Windows plus the `grammers` feature and is ignored by default (`crates/telegram/tests/live_smoke.rs:1-12`). It will not provide Linux or Android coverage. No account credentials or live Telegram tests are part of the proposed portability gates.
- The DPAPI-specific test is inside the Windows-only module (`crates/telegram/src/secrets.rs:143-147`, `275-294`). Generic credential and in-memory store tests remain available cross-platform (`secrets.rs:297-318`).

## Ordered patch plan

These steps need no product decision. Do not change production behavior unless a target check or regression test identifies a concrete failure.

1. **Establish the Linux host gate for both shared crates.** Run `cargo test --locked -p telefs-core -p telefs-telegram`, then `cargo test --locked -p telefs-telegram --no-default-features`. The first checks the default real-transport dependency graph while the ignored Windows live test stays excluded; the second checks the fake-only configuration. Both suites must pass without credentials.
2. **Cross-compile the core for Android ARM64.** Use the NDK target `aarch64-linux-android` and run `cargo check --locked -p telefs-core --target aarch64-linux-android`. This isolates SQLite, BLAKE3, `getrandom`, and Unix file-I/O support before the Telegram transport is included.
3. **Cross-compile Telegram in both feature configurations.** Run `cargo check --locked -p telefs-telegram --target aarch64-linux-android` and `cargo check --locked -p telefs-telegram --no-default-features --target aarch64-linux-android`. The default build proves the pinned grammers and zstd dependency graph compiles for the target; the no-default build proves the fake-only path remains independent of it.
4. **Run the existing fake test suites on an Android test runner.** Configure the target runner for an ARM64 emulator/device and run the core and Telegram tests without the Windows live test. This exercises local SQLite, cache files, positional I/O, `getrandom`, and fake Telegram flows at runtime. No login or real account is required. If the runner exposes a failure, add the smallest failing regression test first, then fix and rerun the host and target gates.

The app-level SAF adapter and persistent Android secret store are not in these owner-independent steps: provider behavior, bindings, and secret protection need the decisions below.

## Verification

Run on 2026-12-23 at `c28a03a` (this branch with the 1.2 fixes merged), Rust 1.100.1, NDK r30, API 33.

| Plan step | Result |
| --- | --- |
| 1. Linux host, core and Telegram | Pass, both default and `--no-default-features` for Telegram |
| 2. and 3. Android ARM64 build | Pass: test binaries built for core and Telegram (default features), `check` for Telegram without them |
| 4. Fake suites on an Android 13 ARM64 phone | 695 passed, 1 failed, 1 ignored (debug build) |

The one failure is `a_hung_chunk_upload_does_not_stop_a_large_ram_staged_write`: after the stalled chunks are retried, the debug build does not move 512 MiB within the test's 90 second bound on the phone. The same suite built with `--release` passes 15 of 15 on the same phone, so this is debug-build speed. No test or timeout was changed.

The `--no-default-features` build of `telefs-telegram` reports three dead-code warnings (`slow_lane_hedge_delay`, `first_success_with_optional_hedge`, `take_round_trip_samples`); it still builds and passes.

## PENDING FOR OWNER

The study at `docs/android-2.0.md` leaves these ten decisions open:

1. Is the app an in-app drive browser with import/export, or must other apps browse it through a `DocumentsProvider`?
2. What are the minimum Android version, target SDK, supported device classes, and native ABIs?
3. Which UI stack and Rust/Kotlin binding should the prototype compare?
4. Which Telegram login flows are required, and how will Android app credentials be provisioned and protected?
5. Which operations are writable at launch, and what should happen offline or during simultaneous edits?
6. What are the default read-cache and write-staging budgets, and may cache data use removable or SAF-backed storage?
7. Which transfers can continue after the app leaves the foreground, with what notification, metering, pause, and cancellation behavior?
8. How should session data and catalog keys behave across device lock, backup/restore, uninstall, and device replacement?
9. What distribution channel and signing/upgrade policy should be used?
10. Which devices, provider types, and real-account scenarios define the 2.0 acceptance gate?
