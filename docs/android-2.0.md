# Android 2.0 Feasibility Study

**Status:** feasibility study and implementation plan, written before the Android code. "Current state" below says what exists now; the study's text is otherwise left as written.

## Current state

- `crates/android-bridge` is a UniFFI facade over `telefs-core` and the Telegram sign-in: files and folders by node id, bounded reads, writes and truncate with per-call cancellation, read-ahead on sequential reads, whole-file import and export (path or file descriptor, with progress and cancellation), folder deletion, upload passes and controls, and sign-in by phone, code, 2FA password or QR. On the Rust side it also keeps the phone's list of drives, opens each one once behind a per-drive lock, and restores a drive's catalog from the channel before the drive is usable. Kotlin gets these through `AndroidBackend`, which carries the real Telegram client and keeps the session in an `AndroidSecretStore` the app must implement; its drive registry finds, adopts and opens drives, including encrypted ones. See `docs/android-2.0-bridge.md`.
- `android/` is a Gradle app (minimum API 29, `arm64-v8a` and `armeabi-v7a`). A build that has the project's Telegram API keys (CI passes the repository secrets to the bridge) is **a real client**: sign-in by phone, code and two-step password, drives of the account, making a drive, listing, upload, download, share, folders, rename and delete. The session is encrypted with an Android Keystore key. A build without the keys, as the unit tests' host library is, stays the demonstration on invented data and says so.
- **Limits of a real build, to know before trusting it with files:** the phone publishes no file list, so what it uploads is not seen by the PC, and the list of a drive made on the phone is lost if the app is uninstalled or its data cleared. A picked file is copied whole into the app's storage before upload and fails when it does not fit the staging limit. Only the open drive's queue is sent. There is no QR sign-in, and signing out keeps the drive list and queued files on the phone, also for a different account.
- System integration (described below as it behaves with the demonstration):
  - **Upload** opens the system file picker. Only the chosen files' names and sizes are read; their contents are not.
  - **Download** asks the system where to save, and **Share** opens the system share sheet with a read-only copy. Both write a short placeholder text instead of real file contents, whatever the file's extension says. A shared copy is kept for an hour and removed at a later share or app start, or at sign out.
  - A `dataSync` foreground service sends the queue, with a notification that offers pause, resume and retry. Opening the app resumes a queue that still has work, and clears a notification left over from a lost queue.
  - An optional **app lock** (off by default) asks for the phone's fingerprint or screen lock at start and after 30 seconds away. Uploads keep running. It hides the screens; it does not encrypt anything. Before Android 13 it also blocks screenshots.
  - After the system kills the process, the app returns to the same screen, drive, folder, file, tab and search (an encrypted drive asks for its password again and does not keep the search). The fake upload queue itself is lost.
- Search looks through the whole drive, not only the open folder.
- Files other apps share to TeleFS are queued into the current folder once a drive is on screen.
- On a real drive, deleted files wait 30 days in the recycle bin (`/.Trash`), with a screen in Settings to restore or empty it. A file not yet sent is never expired. The number of days cannot be changed on the phone yet.
- Saved files are listed under Downloads in the Uploads tab, with pause, resume and open. The list and a pause do not survive the process being killed.
- Uploads wait on a metered network unless mobile data is allowed in Settings, warn at 5% battery and pause at 1% while not charging, and go on by themselves while the service is running. The first upload asks once for the battery optimisation exemption. A locked phone shows the progress without the file name unless Settings allows it.
- Folders can be created and renamed, and files renamed and deleted, on the invented drive.
- The permissions are the Internet, those of the upload service (foreground service, data sync, notifications), of the network check, of the battery exemption request and of the biometric prompt. App data is excluded from backup and device transfer.
- Not done: writing to the drive from other apps, and cancelling from the notification.
- The screens, app lock, picker, download and share, upload service and state restore have JVM tests (Robolectric and Compose). They do not replace a run on a device.
- `.github/workflows/android.yml` builds the bridge and its Kotlin bindings, runs the unit tests and release lint, checks the unsigned release APKs (one per ABI) and uploads them, then builds debug-signed smoke test APKs. It does not run anything on a device.

### Run on a real phone

On a Fossibot F101 Pro (Android 13), the instrumented smoke test passed in the debug and minified (R8) builds: from commit `9bcd976` as `arm64-v8a` and as `armeabi-v7a`, and again from `6f13e79` as `arm64-v8a`. It loads the Rust library and calls records, enums, byte arrays, objects, errors and suspend functions across the Kotlin bindings: create a folder and file, write, truncate, sync, close, read, cancel a read, delete, and sign in against a fake Telegram. The drive's remote side is memory. The screens over invented data, with the upload service and its notification, were also driven by hand on the same phone (builds of `6f13e79` and `12a640f`); problems found there were fixed afterwards.

Never tried on a device: the system file picker, download, share, the app lock, resuming the queue when the app opens, the fixes made after `12a640f`, folder deletion with contents through the bridge, the bridge's upload list and controls, import and export, read-ahead, opening a drive and catalog restore, QR sign-in and the session check through the bridge, and the Android 15 time limit. Nothing has been run against a real Telegram account through the app, on an API 29 device or emulator, or on a Galaxy A02. The unsigned release APKs have not been installed.

## Outcome

An Android client is feasible as a new platform app that reuses the Rust domain and Telegram layers. It is not a direct port of the Windows desktop app: the desktop agent, tray UI, named-pipe IPC, WinFsp adapter, and Windows secret store cannot be used unchanged.

Rust provides supported Android standard-library targets and cross-compiles them with the Android NDK. That establishes a viable toolchain path, not compatibility of this workspace's full dependency graph. No Android target build was run for this study. [Rust Android targets](https://doc.rust-lang.org/rustc/platform-support/android.html)

The first technical gate should be a small Android build of the shared core, followed by a device proof of Telegram login and a streamed file transfer. The 1.2 multi-device sync design is a likely dependency for a useful Android client, but its current design document still marks the protocol as design work; 2.0 should depend on the completed, tested sync contract rather than assume it is ready.

## What can be reused

| Existing component | Reusable work | Android work still needed |
| --- | --- | --- |
| `telefs-core` | Catalog, volume operations, upload queue, streaming, integrity checks, cache policy, encryption, and storage traits. Its interfaces separate the volume from the Telegram backend. | Point the catalog, journal, and cache at app-private storage. Set phone-appropriate cache and write-buffer budgets. Cross-compile SQLite and all dependencies for the chosen Android ABIs. |
| `telefs-telegram` | Telegram auth state machine, channel/storage logic, range planning, snapshots, retry classification, and `grammers` transport. `SecretStore` is already an interface; the existing DPAPI implementation is Windows-only. | Add an Android secret-store implementation, host the async runtime, and verify the pinned `grammers` dependency graph against the NDK. Preserve QR, phone/code, 2FA, FloodWait, cancellation, and logout behavior. |
| Platform-independent tests and fakes | Core volume and fake Telegram storage tests can continue to exercise most domain behavior without a live account. | Add Android-target build checks and platform tests for lifecycle, SAF permissions, Keystore behavior, and process interruption. |
| `telefs-agent`, `telefs-ui`, `telefs-fs`, `telefs-sparse`, `telefs-ipc` | Some domain models and protocol ideas may inform an Android facade. | These are not reusable as an Android app as-is: they include desktop lifecycle, Win32/WinFsp, Windows paths, tray UI, or local pipe assumptions. |

The existing core stores its catalog and cache through local files and SQLite, so those files should live in the app's private data directory. Android's app-specific internal storage is designed for private app data. Use the Storage Access Framework (SAF) for user-selected files and folders, not as a replacement for the core's local database directory. [Android app-specific storage](https://developer.android.com/training/data-storage/app-specific)

## Android integration boundary to evaluate

Keep Android lifecycle and framework APIs at the Android edge, with a narrow Rust facade for volume operations, Telegram state, progress, and cancellation. The owner still needs to choose the UI stack and binding approach; JNI or generated bindings such as UniFFI should be compared in a small build spike rather than selected from this study alone.

SAF has two distinct uses:

1. **Import and export:** call the system picker to let the user choose a local document or tree, then stream bytes into or out of TeleFS. Persist the URI grant only when the product needs to reuse that location later. Grants can be revoked, so every operation must handle lost access as an ordinary recoverable error. [Open files with SAF](https://developer.android.com/guide/topics/providers/document-provider)
2. **Expose TeleFS to other Android apps:** implement a custom `DocumentsProvider`. A picker intent alone does not make a Telegram-backed drive appear as a browsable system storage provider. This is a separate integration surface with its own list, open, create, rename, delete, and permission contracts. [Create a custom document provider](https://developer.android.com/guide/topics/providers/create-document-provider)

Do not model a SAF URI as a filesystem `Path`. `ContentResolver` may return a pipe or socket for a file descriptor, and provider read/write behavior varies. The adapter must support streaming, cancellation, and provider errors without assuming random access, seek, or truncate semantics. [ContentResolver file access](https://developer.android.com/reference/android/content/ContentResolver)

## Main risks and constraints

- **Native build and dependency compatibility.** Rust supports Android targets such as `aarch64-linux-android` and `x86_64-linux-android` with an NDK, but the app must still build every native dependency for each selected ABI. `rusqlite` uses bundled SQLite in this workspace; `grammers`, Tokio, and `getrandom` also need a real NDK-target check. Start with 64-bit ARM and add other ABIs only if the owner requires them. [Android NDK ABIs](https://developer.android.com/ndk/guides/abis)
- **Memory and local storage.** When memory staging is enabled, the core's default limit is 1 GiB and its hard cap is 4 GiB. Neither is a safe phone default. The Android profile needs an explicit, conservative, configurable budget and clear backpressure when storage or RAM is low. Do not drop unconfirmed data when Android stops the process or reclaims space.
- **Background transfers and process death.** Android may stop the app while it is backgrounded. Current platform guidance distinguishes deferrable work from user-started long transfers; user-initiated data-transfer jobs require an ongoing notification, while foreground-service and job quotas vary by Android and target SDK. Android 15 adds a limit for `dataSync` foreground services when targeting API 35, and Android 16 applies job quotas to work started from foreground services. The app must persist transfer state, resume safely, and avoid promising desktop-style always-on uploads. [Background transfer options](https://developer.android.com/develop/background-work/background-tasks/data-transfer-options), [user-initiated transfer jobs](https://developer.android.com/develop/background-work/background-tasks/uidt), [foreground-service limits](https://developer.android.com/develop/background-work/services/fgs/timeout)
- **SAF provider differences.** Local storage, cloud providers, and removable storage can have different latency, seek support, failure modes, and grant lifetimes. Large-file transfer must remain streamed; the app must not load whole files into RAM as a workaround.
- **Credentials and encryption.** Telegram session bytes and application credentials need an Android-specific store. Android Keystore can keep key material non-exportable; use it to protect a key that seals app-private session data, and define recovery behavior for key invalidation, device restore, and uninstall. Keep this separate from the existing password-wrapped TeleFS data key. Never log login tokens, session bytes, API hashes, or passwords. [Android Keystore](https://developer.android.com/privacy-and-security/keystore)
- **KDF and battery cost.** The current default Argon2id parameters use 64 MiB of memory. Measure unlock time and memory pressure on the minimum supported device; do not weaken encryption solely to improve startup time.
- **Shared-drive compatibility.** Android must use the same catalog schema, encryption format, confirmed-upload rules, and conflict handling as desktop clients. Cross-device sync must preserve confirmed data and keep conflicting edits as recoverable copies. Enable mobile writes only after the final sync protocol is implemented and verified across clients.

## Implementation plan

1. **Set the product boundary.** Decide whether 2.0 is an in-app drive browser with import/export, or also a system-wide `DocumentsProvider`. Define the first-release operations and offline expectations.
2. **Prove the native build.** Add a minimal Android host and Rust library facade on a temporary spike branch. Build `telefs-core` for the selected NDK target, resolve SQLite and other native dependencies, and exercise a catalog open/write/migration in app-private storage.
3. **Prove the platform security seam.** Implement a small Android-backed `SecretStore` prototype with Keystore-protected session data. Verify logout, app restart, device lock/unlock, key invalidation, backup/restore, and uninstall behavior without using real Telegram credentials.
4. **Prove Telegram on-device.** Reuse the existing auth and storage layers against a test account and channel. Cover login, QR refresh or phone/code/2FA, upload/download streaming, FloodWait, network loss, cancellation, and process restart.
5. **Prove SAF behavior.** Implement import/export through the system picker, persisted grants, and revocation handling. Test local and cloud document providers, large streams, user cancellation, and out-of-space failures. If system-wide access is required, prototype a `DocumentsProvider` as a separate gate.
6. **Build the app experience.** Add browse/search, file operations, transfer progress, pause/resume, conflict reporting, and accessible Android UI. Keep UI actions and Rust work cancelable and safe across activity recreation.
7. **Integrate background work and sync.** Choose the appropriate Android job API for each transfer type. Verify notification, metered-network policy, retry, pause/resume, and process-death behavior. Integrate only with the completed shared-drive sync protocol.
8. **Run the compatibility gate.** Test the chosen Android versions and ABIs on an emulator and physical devices. Check migration from a desktop-created drive, simultaneous clients, conflicting edits, low memory/storage, permission revocation, and encrypted data recovery before calling the 2.0 app ready.

## Decisions

Recorded on 2026-12-24. Where a decision differs from the study above, the decision wins.

| # | Topic | Decision | State |
| --- | --- | --- | --- |
| 1 | Access from other apps | The drive is also exposed to other Android apps through a `DocumentsProvider`, in addition to the in-app browser | Pending final confirmation |
| 2 | Devices | Floor is Android 10 (API 29), with the Galaxy A02 (32-bit `armeabi-v7a`, 2 GB RAM) as the reference low-end device; it must also run on the Redmi Note 8. ABIs: `arm64-v8a` and `armeabi-v7a` | Decided |
| 3 | Interface | A rich, carefully designed interface, not the plain desktop look. A mockup is approved before any UI code. Kotlin/Compose with UniFFI is the working choice for the prototype | Decided; stack provisional |
| 4 | Login | Same as the desktop app | Decided |
| 5 | Writes in the first release | Upload, create folder, rename and delete; no in-place editing; offline reads only what is cached | Decided |
| 6 | Budgets | 2 GB read cache and 128 MB RAM write buffer, in app-private storage | Decided; needs a low-end profile (below) |
| 7 | Background transfers | Continue with a notification that offers pause and cancel, dismissible by the user where Android allows it | Decided |
| 8 | Session and lock | Optional app lock with PIN or fingerprint, off by default. Session protected by Android Keystore and excluded from backup | Decided |
| 9 | Distribution | APK on GitHub only, no Play Store | Decided |
| 10 | Acceptance | Physical device plus emulator, test account, phone and desktop on one drive, network loss, process death, low space | Decided |

### Consequences of the low-end floor

- The Galaxy A02 runs a 32-bit userspace and has as little as 2 GB of RAM and 32 GB of storage. `armeabi-v7a` must build and be tested, and address space is limited.
- The 2 GB cache and 128 MB buffer defaults should scale down with available RAM and free space on such devices. A measured upload with a 128 MB buffer peaked at about 158 MB of process memory on an arm64 phone, before any app UI.
- Key derivation and hashing have not been measured on a 32-bit or low-end device.
- The acceptance gate (10) runs on an arm64 phone and on an emulator with an A02 profile (Android 10, 32-bit, 2 GB RAM); no physical A02 is available.

### Notification limits

Whether a user can swipe away the notification of a running transfer depends on the Android version and the job or service type used. This needs a check on each supported version.

## Decisions of 2026-12-27

All final. Where one differs from the text above, it wins. "Missing" items are not built yet.

| # | Decision | State |
| --- | --- | --- |
| 4 | The upload buffer is in storage, never only in RAM | Done in the bridge's phone profile |
| 5 | Copy the whole source file first when free space allows with a comfortable margin, otherwise send in parts | Done: copied whole up to half the free space, otherwise sent in parts from the original. A send in parts shows progress and can be cancelled; if it stops (also when Android kills the app) it is listed to be tried again, and what was sent is kept |
| 6 | Cancel removes the file and what was uploaded, after one confirmation; the original is untouched | Done (demo screens; bridge `cancelUpload`) |
| 7 | Wi-Fi only by default, mobile data can be allowed | Done (a metered network counts as mobile data) |
| 8 | No pause at 15%; warn at 5%, pause at 1% when not charging, resume when charging | Done while the service or the app is running; not after Android kills the process |
| 9 | On the first upload ask for the battery optimisation exemption, never again | Done; needs a phone check |
| 11 | Asking an encrypted drive's password after a restart is configurable, on by default | Done (settings switch, on by default); needs a phone check |
| 12 | A file open in another app stays readable until closed when the app locks | Done: an open file is not cut off when the app locks; needs a phone check |
| 13 | No read-only preview release: the owner's test build is complete | The app opens a real drive; needs a phone check |
| 14 | With the app lock on the drive stays visible to other apps; an option to hide it, off by default | Done: read-only `DocumentsProvider`, with the hide option; needs a phone check |
| 15 | App id `io.github.bielxdh3.telefs` | Done |
| 18 | Sync is on only when the same drive is also used on a PC | The phone publishes its file list. It changes a PC drive only when the PC syncs it, and only reads it otherwise; it publishes nothing for encrypted drives |
| 19 | Upload, create folder, rename, delete on the phone | Done on the invented drive; the bridge has all four |
| 20 | The phone works and uploads with no PC | Done in the app; needs a phone check |
| 23 | Hide the file name on the lock screen, keeping the progress bar, configurable | Done; needs a phone check |

## References

- [Rust Android targets and NDK requirements](https://doc.rust-lang.org/rustc/platform-support/android.html)
- [Android NDK ABIs](https://developer.android.com/ndk/guides/abis)
- [SAF document access](https://developer.android.com/guide/topics/providers/document-provider)
- [Custom `DocumentsProvider`](https://developer.android.com/guide/topics/providers/create-document-provider)
- [Android Keystore](https://developer.android.com/privacy-and-security/keystore)
- [Background transfer options](https://developer.android.com/develop/background-work/background-tasks/data-transfer-options)
- [User-initiated data-transfer jobs](https://developer.android.com/develop/background-work/background-tasks/uidt)
- [Foreground-service limits](https://developer.android.com/develop/background-work/services/fgs/timeout)
- [`grammers-client` 0.12.0](https://docs.rs/grammers-client/0.12.0/grammers_client/)

Platform references checked on 22 December 2026. Real Telegram login on Android, SAF interoperability, and app performance on a device remain unvalidated.
