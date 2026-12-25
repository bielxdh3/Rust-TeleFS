# Android 10 and armv7 compatibility audit

**Status:** source and manifest audit, written before the Android app existed. The findings below that changed since are summarised here; `docs/android-2.0.md` records what was run on a phone.

**Since the audit:** `android/` and `crates/android-bridge` exist, with `minSdk` 29 and both ARM ABIs. `.github/workflows/android.yml` builds the APKs with NDK 30.0.16248370 (`rust.yml` still uses the runner's latest NDK). There is still no Keystore-backed `SecretStore` or `DocumentsProvider`; the app uses the system picker and share sheet over fake data only, the bridge applies `DeviceResourceProfile` when it opens a drive in Rust (not yet reachable from Kotlin), and the API 29 emulator tests have not been run. File and line references below are as of the audit.

## Target and audit boundary

The owner-confirmed floor is Android 10 (API 29), 2 GiB RAM, and both `armeabi-v7a` and `arm64-v8a`. The physical Galaxy A02 is unavailable, so its results must not be claimed. The device plan is a Fossibot F101 Pro plus an API 29 emulator configured with an A02 hardware profile.

At the time of the audit the workspace had no Android app module, Android manifest, Gradle configuration, or JNI boundary. The Rust workspace contains desktop and Windows crates as well as the shared core and Telegram crates (`Cargo.toml:1-3`). Android work should target `telefs-core`, `telefs-telegram` and `telefs-android-bridge`; the desktop agent and UI are not an Android app.

**Security verdict:** this static audit found no TLS-root path in the shared crates and no Android-persistent `SecretStore`. The missing Keystore adapter blocks secure persistent login readiness. No credentials, session data, or user logs were inspected.

## Findings

| Area | Evidence and assessment |
| --- | --- |
| Android API and NDK | The CI workflow configures API 29 linkers for both Android ARM targets and compiles the shared test binaries (`.github/workflows/rust.yml:40-62`). It uses `$ANDROID_NDK_LATEST_HOME`, so the NDK revision is not pinned. There is still no Android app manifest or `minSdkVersion`; CI configuration does not establish the packaged app's minimum. `rust-toolchain.toml` selects floating `stable`; the workspace floor is Rust 1.88 (`Cargo.toml:5-8`, `rust-toolchain.toml:1-3`). Pin the NDK used by the app and set its minimum to API 29 before treating app builds as reproducible. |
| 32-bit target and atomics | Core and Telegram use 64-bit atomics for counters and state (`crates/core/src/db.rs:10,54`; `crates/core/src/volume.rs:24,379-430`; `crates/core/src/cache/budget.rs:4,12-22`; `crates/telegram/src/grammers_impl.rs:19,836-842`). Local Rust 1.97.1 reports `target_pointer_width="32"` and `target_has_atomic="64"` for `armv7-linux-androideabi`. This resolves the target-spec concern, but it is not a compile or runtime result for this workspace. |
| File offsets and mmap | Core file sizes and offsets use `u64`; positional Unix file I/O passes `u64` offsets through `FileExt` (`crates/core/src/catalog.rs:20-30`; `crates/core/src/fsio.rs:6-20`). Import reads files by part and block rather than loading a whole source file (`crates/core/src/volume/import.rs:250-286,404-450`; `crates/core/src/stream.rs:252-265,332-345`). No mmap API or mapping dependency was found in core or Telegram source. The lockfile has `memmap2` under the desktop `winit` graph (`crates/ui/Cargo.toml:18-25,37-39`; `Cargo.lock:5374-5392`); do not pull the desktop UI graph into the mobile target. |
| Files larger than 4 GiB | Core accepts logical files up to 1 PiB and stores catalog sizes as `u64` (`crates/core/src/volume.rs:31-32`; `crates/core/src/catalog.rs:20-30,113-129`). `Volume::read` takes a `usize` buffer length and clamps it to `usize::MAX` (`volume.rs:1204-1224`), which is the expected 32-bit boundary for each call. Telegram upload part indexes are `u32` and oversized part counts are rejected (`volume.rs:1950-1955`); the per-document Telegram limit is 4,194,304,000 bytes for premium uploads, below 4 GiB (`crates/telegram/src/ranges.rs:22-30`). Existing tests exercise streaming and backpressure but do not establish 64-bit file-offset behavior above 4 GiB (`crates/core/tests/volume.rs:359-389`; `crates/core/tests/ram_budget.rs:259-296`). An Android ARMv7 sparse-file test is still required. |
| Whole-range allocation | Although Telegram fetches remote data in 512 KiB cells (`crates/telegram/src/ranges.rs:5-7,51-67`), `read_range_from` allocates a `Vec` for the full requested `len` before fetching (`crates/telegram/src/storage.rs:1047-1066`). A caller can therefore request a multi-gigabyte result and exhaust a 32-bit process. The Android `DocumentsProvider` adapter must issue bounded reads and must never request an entire large document as one `Vec`. |
| Memory profile | The product decision is a 2 GiB read cache and 128 MiB RAM write buffer, with smaller low-end profiles (`docs/android-2.0.md:67,73-78`). No Android code applies that profile yet. `VolumeConfig::default` disables RAM staging but has a 10 GiB cache limit (`crates/core/src/volume.rs:101-114`). If RAM staging is enabled, its default is 1 GiB and its constant maximum is 4 GiB; the comment says 1 GiB maximum while the constant is 4 GiB (`volume.rs:35-37`). The app must explicitly apply the mobile profile and test scaling/backpressure under the 2 GiB emulator profile. |
| SQLite and native dependencies | Core uses `rusqlite` with bundled SQLite (`Cargo.toml:11-20`; `crates/core/Cargo.toml:10-21`). The lockfile resolves `libsqlite3-sys` with `cc` (`Cargo.lock:2270-2280`). Telegram also uses `zstd`, whose locked `zstd-sys` dependency uses `cc` (`crates/telegram/Cargo.toml:30-36`; `Cargo.lock:5698-5723`). These C builds must be verified with the pinned NDK for both Android ABIs. The lockfile alone does not prove they compile. |
| `getrandom` | Core and Telegram directly use `getrandom` 0.3.4 (`Cargo.toml:20`; `crates/core/Cargo.toml:19`; `crates/telegram/Cargo.toml:24`). The pinned grammers 0.12 graph also uses 0.4.4 (`Cargo.lock:1718-1778`). Both crate versions document Linux/Android support and an API 23 minimum for the Linux syscall-only option, below the API 29 product floor. Runtime entropy, early startup, and target linking have not been tested here. |
| TLS roots | No TLS or certificate-root API was found in core or Telegram source. The lockfile's Rustls/platform-verifier path belongs to the desktop agent's `ureq` dependency (`crates/agent/Cargo.toml:27-30`; `Cargo.lock:4115-4139,4603-4614`). It is not evidence that an Android app has a configured trust store. If an Android HTTP client is added, choose Android system trust explicitly and test it separately. |
| Android secret storage | Telegram exposes a `SecretStore` interface and an in-memory implementation (`crates/telegram/src/secrets.rs:21-69`); the persistent DPAPI implementation is Windows-gated (`secrets.rs:143-153`). There is no Android Keystore-backed store in the current workspace. The 2.0 app cannot claim persistent secure login compatibility until that adapter exists and is tested. |

## Test plan

### Build matrix

The current CI workflow configures both API 29 ARM linkers and builds the core and Telegram test binaries for both targets, then checks Telegram without default features (`.github/workflows/rust.yml:40-62`). This is compile coverage only; it does not run those tests on an Android runtime and is not a passing result by itself. After the app and pinned NDK configuration exist, use the same target matrix for the packaged app as well:

```text
cargo test --no-run --locked -p telefs-core -p telefs-telegram --target armv7-linux-androideabi
cargo check --locked -p telefs-telegram --no-default-features --target armv7-linux-androideabi
cargo test --no-run --locked -p telefs-core -p telefs-telegram --target aarch64-linux-android
cargo check --locked -p telefs-telegram --no-default-features --target aarch64-linux-android
```

The default Telegram build covers the pinned grammers transport and C-backed dependencies. The no-default-features build keeps the fake transport path covered. Do not use `--workspace` as the Android target: it includes desktop and Windows crates.

### Device and emulator matrix

1. **Fossibot F101 Pro:** the read-only command `adb -s <F101 serial> shell getprop ro.product.cpu.abilist` returned `arm64-v8a,armeabi-v7a,armeabi` on 2026-12-24. This confirms the device advertises 32-bit ARM binaries. Install and exercise both 64-bit and 32-bit app variants in the later device test; this ABI query alone does not prove app compatibility or API 29 behavior.
2. **A02-profile emulator:** configure API 29 and 2 GiB RAM. Verify its API and `ro.product.cpu.abilist`; the profile name alone does not prove the system image runs ARMv7 code. Use an `armeabi-v7a` API 29 image for combined-floor coverage when available. If the image lacks that ABI, record API and ABI results separately and keep the combined compatibility gate open.
3. **Physical-device reporting:** label all emulator and F101 results by device, API, ABI, and build variant. State that no physical A02 was tested.

### Runtime cases

- Run the core and fake Telegram suites on ARMv7 and ARM64 using temporary app-private directories and fake storage only. Cover SQLite schema creation/migration, WAL reopen after process restart, encryption/key generation, random file IDs, cancellation, and recovery of pending writes.
- On ARMv7, create a sparse local file larger than 4 GiB, write/read a small block below and above the 4 GiB boundary, close and reopen it, and verify its length and bytes. Keep each operation bounded; do not materialize the whole file or send it through a live Telegram account.
- Exercise remote reads across 512 KiB fetch-cell boundaries with bounded request sizes. Include an assertion in the Android adapter test that no provider read allocates the full document size.
- Under the A02 emulator's 2 GiB profile, run concurrent imports, reads, upload backpressure, background/foreground transitions, low-storage handling, cancellation, and process restart. Start with the documented 2 GiB cache and 128 MiB RAM buffer, verify the low-end profile reduces them where needed, confirm dirty bytes remain recoverable, and record peak process memory. The app must not inherit desktop-sized defaults.
- Once the Android secret-store adapter exists, test synthetic session bytes through app restart, logout removal, key invalidation, backup exclusion, and device lock. Confirm no secret bytes appear in logs; a real Telegram account is not needed for this compatibility check.
- If the Android app later adds HTTPS, test valid system-trusted certificates, expired/untrusted certificates, and trust-store updates on API 29. The current shared crates have no HTTPS root path to test.

## Compatibility readiness criteria

Android 2.0 compatibility is ready only when all of these are evidenced:

1. A pinned Rust/NDK toolchain builds the app's Rust libraries for `armeabi-v7a` and `arm64-v8a`, including bundled SQLite and zstd, with the app minimum set to API 29. The configured CI matrix is green on the exact source revision.
2. The ARMv7 and ARM64 shared-crate suites pass with fake storage, and the API 29 A02-profile emulator passes the required startup, persistence, low-memory, cancellation, and restart cases.
3. The F101 Pro runs both ABI variants, and ARMv7 large-offset tests pass across 4 GiB without whole-file allocations or truncation.
4. The Android app uses an explicit memory profile suitable for 2 GiB devices and preserves dirty data under memory pressure and process death.
5. The test report names the emulator and F101 configurations and explicitly says that no physical A02 was tested.

This audit does not close overall 2.0 readiness. The `DocumentsProvider`, real file transfer through the system picker, the Keystore-backed secret store and the connection of the app to a real drive are still separate implementation and validation gates.

## References

- [Rust Android targets and NDK requirements](https://doc.rust-lang.org/rustc/platform-support/android.html)
- [Android NDK ABIs](https://developer.android.com/ndk/guides/abis)
- [`getrandom` 0.3.4 platform support](https://docs.rs/crate/getrandom/0.3.4/source/README.md)
- [`getrandom` 0.4.4 platform support](https://docs.rs/crate/getrandom/0.4.4/source/README.md)
