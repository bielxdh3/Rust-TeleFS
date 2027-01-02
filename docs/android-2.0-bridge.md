# Android 2.0 bridge and DocumentsProvider

**Status:** architecture plan, partly implemented. `crates/android-bridge` exists (see "UniFFI surface" and "Drives on the phone"); the `DocumentsProvider`, a Keystore store and the app's use of the real Telegram client do not.

## Decision

Keep `telefs-core` platform-neutral and add a narrow UniFFI crate for Android. The Kotlin `DocumentsProvider` should return a seekable proxy file descriptor backed by core range operations. A pipe only supports sequential access, while a full local copy would duplicate large remote files and delay first access. Android's `StorageManager.openProxyFileDescriptor()` is intended for seekable files backed by network or cloud storage and passes offsets to `ProxyFileDescriptorCallback` methods ([StorageManager API](https://developer.android.com/reference/android/os/storage/StorageManager), [callback API](https://developer.android.com/reference/android/os/ProxyFileDescriptorCallback)).

The product floor is Android 10 (API 29), so the proxy descriptor API introduced in API 26 is available. Keep the provider in the app's normal process and share one bridge/session instance between the app and provider. Do not open the same catalog independently in a provider-only process.

## DocumentsProvider to core contract

Use opaque document IDs backed by persistent core `NodeId`s, not virtual paths. The catalog documents stable node IDs and each `Node` includes its ID and parent ID (`crates/core/src/catalog.rs:1-34`). Android accepts a string document ID, so the bridge should encode and validate the numeric ID internally.

| Android operation | Bridge/core operation | Current state |
| --- | --- | --- |
| `queryRoots`, `queryDocument` | Return root and `Node` metadata | `stat_id` is available; `Node` has name, kind, size, times, and read-only state (`crates/core/src/volume.rs:845-857`, `crates/core/src/catalog.rs:19-34`). Kotlin derives MIME type from the name and falls back to `application/octet-stream`; MIME type is not core metadata. |
| `queryChildDocuments` | List children by parent document ID | `list_id` is available (`crates/core/src/volume.rs:854-857`). |
| `openDocument("r")` | Open by stable node ID; expose size and `readAt(offset, length)` | `open_id` opens a file by node ID; `read` supports random offsets and EOF-short reads; `read_cancellable` accepts a per-read token. |
| `onGetSize` | Return current size for the opened handle | `fstat(handle)` already returns its `Node` metadata (`crates/core/src/volume.rs:913-915`). |
| `createDocument` | Create a new file or folder by parent ID and return the new document ID | `Volume::create_in` creates a file and `mkdir_in` a folder by parent ID. |
| `openDocument("w"/"rw")` | Open a newly created, unpublished file and stream callback buffers to it | Core writes by offset and supports staging limits/backpressure (`crates/core/src/volume.rs:43-75`, `1273-1347`), but the provider must reject writes to published files. `write_cancellable` accepts a per-operation token. |
| Truncate mode | `truncate(length)` on the opened file | `truncate` exists and extends with zeros or drops the tail (`crates/core/src/volume.rs:1365-1369`). `truncate_cancellable` accepts a per-operation token. |
| `onFsync` | Flush the current file locally | `flush` makes disk-backed staged bytes durable and queues upload; it does not wait for remote confirmation (`crates/core/src/volume.rs:1082-1112`). |
| `onRelease` | Close the bridge handle | `close` releases the handle and queues dirty data, but does not fsync (`crates/core/src/volume.rs:1062-1080`). |
| `renameDocument`, `deleteDocument` | Rename/move or delete by node ID | `rename_id` and `delete_id` apply the same checks, cache invalidation, tombstones, and upload cancellation as the path-based methods. |

Android's `openDocument()` accepts modes and an opening `CancellationSignal`. A proxy descriptor supplies `onGetSize`, `onRead(offset, size)`, `onWrite(offset, size)`, `onFsync`, and `onRelease`; reads must fill the requested size unless EOF is reached. Map the requested mode to an explicit open policy, truncate when the requested mode requires it, and reject unsupported modes instead of silently treating them as read/write ([DocumentsProvider API](https://developer.android.com/reference/android/provider/DocumentsProvider), [proxy callback](https://developer.android.com/reference/android/os/ProxyFileDescriptorCallback)).

For writes, pass each Android callback buffer to core and return only after core accepts that range or returns an error. Never concatenate a complete document in Kotlin or Rust memory. For picker-based import, Kotlin can read the selected `ContentResolver` stream in bounded chunks and send those chunks through the same write-at path. The bridge's `import_file` takes a path or the descriptor of a regular file and sends it without a local copy; a pipe is refused as `needs_staging`.

## UniFFI surface

`crates/android-bridge` holds the facade (`drives`, `facade`, `login`, `uploads`, `error`, `runtime`, plain Rust tested on the host against fake storage) and the UniFFI shell (`ffi`). `android/build-bridge.sh` builds the library for both ABIs and generates the Kotlin bindings. No generic parameter, Tokio type, core handle or raw `CoreError` reaches Kotlin.

- `Drive`: `stat`, `uid` and `byUid` (a name for a node that is the same on every device), `listChildren(id, offset, limit)` (name order; a short page is the last), `mkdir`, `createFile`, `open`, `rename` (never replaces), `delete` (a file or an empty folder), `deleteTree(id, cancel)`, `uploads(dayStartMs)`, `pauseUpload`, `resumeUpload`, `cancelUpload` and `resolveUnverified(id, keep)`.
- `deleteTree` deletes contents before their folder, one node at a time. What is moved out of the folder meanwhile is kept. It refuses the root, and stops at the first failure or cancellation: what was deleted stays deleted.
- `uploads` returns every unfinished upload and those confirmed since `dayStartMs`. Pause, resume and cancel take the node id and publication id shown, and return `false` if that upload is gone or replaced. Cancel also deletes the file. `pauseAllUploads` pauses every unfinished upload and `resumeAllUploads` resumes every paused one; `retryFailedUploads` queues the failed ones again; all three return how many.
- Upload executor: suspend `runUploads(gate, cancel)` makes one pass over every due upload, up to 8 files side by side, and returns `false` without starting if the app's `UploadGate` says no. `nextUploadDue()` says when to run the next pass. Suspend `stopUploads()` stops what writers have on the wire and returns how many files have edits only in memory; while that is not zero the process has to stay alive and keep sending. `ramOnlyUploads()` returns the same count and stops nothing.
- `Drive` transfers: suspend `importFile(source, parent, name, progress, cancel)` sends a file of the phone as a new file without a local copy (it needs the network and never replaces; a source that is not a regular file fails with `needs_staging`). Suspend `exportFile(id, dest, progress, cancel)` writes a drive file to a new path or into a descriptor opened for writing. A failed export leaves no file at a path; a document behind a descriptor is left for the app to delete.
- `OpenFile`: `stat`, suspend `readAt(offset, len, cancel)` (at most 1 MiB), suspend `writeAt(offset, data, cancel)`, suspend `truncate(len, cancel)`, `syncLocal()` and `closeFile()`. While reads follow each other, the next 1 MiB chunk is fetched into the cache ahead of them; a jump or closing the file stops that fetch, and nothing is read ahead where the core would not cache it. Releasing the object after writing without `closeFile()` holds the file as `unverified`.
- `Login`: `state`, `qrUrl`, and suspend `check`, `requestCode`, `submitCode`, `submitPassword` and `runQr`. Steps run one at a time, and a new step stops a waiting QR code.
- `Cancellation`: `cancel()` stops the calls it was given to. Cancelling a Kotlin coroutine does not.
- `BridgeException.Failed`: a stable `code` and, when the server gave one, `retryAfterSeconds`. No Rust message or path.
- `bridgeVersion()`. The `smoke` cargo feature adds test-only exports over fakes; release libraries are checked not to have them.

The calls run on one Tokio runtime owned by the bridge. `AndroidBackend(dataDir, device, appStore)` (behind the default `grammers` feature) builds the real Telegram client and gives `login()` and `drives()`. It reads the API credentials and the session through the `AndroidSecretStore` the app implements; it connects on the first login check or drive operation. `Drive` comes from the `DriveRegistry` (below) and `Login` from the backend; neither has a constructor of its own.

Missing: the app implements neither `AndroidSecretStore` nor `DriveKeyStore` (there is no Keystore storage) and does not create an `AndroidBackend`.

## Drives on the phone

`drives::Registry` is the Rust side of opening a drive. Kotlin reaches it as `DriveRegistry`: `drives`, `add`, `discover(cancel)` (the drive channels of the account), `adopt(channelId, cancel)`, `open(id, cancel)` and `openEncrypted(id, password, keyStore, cancel)`, where `keyStore` keeps only the password-wrapped key. It is tested against a fake transport only. It keeps the list of drives in the app's private directory, opens at most one volume per drive in a process (opening waits only for another call opening the same drive, can be cancelled, and only one password key is derived at a time), asks for the password of an encrypted drive the first time, and applies one device profile to all of them: cache and write buffer limits scaled to the phone's memory and free storage, and the Android boot identity. The write buffer is kept on the disk, not only in RAM. A drive with no local catalog is first restored from the channel's snapshot, with its folder routes, and does not open until that succeeds (a channel without a snapshot starts empty); the phone deletes nothing on the remote. Publishing snapshots, joining the PC's sync and creating channels are not done.

## What the app does today

`upload/UploadService` is a `dataSync` foreground service with a notification that offers pause, resume and retry. It drives the `UploadExecutor` interface, which mirrors the upload calls of `Drive`. `BridgeUploadExecutor` implements it over a bridge drive, but the app does not open one yet, so it runs `FakeUploadExecutor`, which advances counters. The screens act on the same queue. The service is not restarted by the system: a queue resumes when the app is opened again, and the fake queue does not survive the process. The notification does not offer cancel.

The file picker, "save as" and the share sheet are wired to the fake drive: picked files give only a name and size, and `FileExporter` writes placeholder text where `exportFile` will go. Shared copies are handed out read-only from the app's cache.

Still to do for the provider: opaque string document IDs, and refusing writes to published files (`Node.version == 0` marks an unpublished one; the bridge's `Node` does not expose it, and `open` does not gate writes).

## Missing core support

1. **Stable-ID volume operations.** `stat_id`, `list_id`, `open_id`, `create_in`, `mkdir_in`, `rename_id`, and `delete_id` cover the provider's namespace operations with the same volume checks and side effects as the path-based methods. The provider must not reconstruct paths from a stale URI after a rename.
2. **Per-operation cancellation.** `read_cancellable`, `write_cancellable`, and `truncate_cancellable` end one operation without quiescing the volume. A cancelled truncate leaves the length unchanged. Only RAM staging splits a write. While a split write is under way an upload may send parts but does not publish them, so no half of a write is ever published by a cancel. A write cancelled after part of it was applied holds the file as `unverified`: the accepted bytes are kept, nothing is published, and the app resolves it with `resolve_unverified`. A split write that fails for another reason returns its error and leaves the accepted bytes queued for upload.
3. **FFI-safe errors and lifetime.** Done in the bridge: `CoreError`, Telegram and secret-store errors map to stable codes, and each open file has one explicit close.
4. **Stream convenience.** There is no generic `AsyncRead`/`Read` import entry point; import requires a regular file. A new stream-import API is optional for this bridge because repeated bounded `writeAt` calls already handle SAF input without whole-file buffering.
5. **Recovery by ID.** Core restores dirty upload jobs during `Volume::open` and exposes `unverified()` and the path-based `resolve_unverified()`. The bridge resolves by node id and reports such files as `Unverified` in `uploads`.
6. **Durable RAM staging.** The bridge's phone profile now stages on the disk; this applies only if RAM staging is turned on again. The product profile calls for a 128 MiB RAM write buffer (`docs/android-2.0.md:66-67`), but current `memory_staging` is volatile. On restart, `recover_volatile_entries()` restores the published size, removes the upload job, and discards the volatile bytes (`crates/core/src/cache.rs:1438-1486`). `persist_pending_writes_to_disk()` can spill RAM data to disk during normal operation or shutdown, but Android can kill the process before that call runs (`crates/core/src/volume.rs:1165-1170`). Add a durable backing journal/spool beneath the bounded RAM working set, or use disk-backed staging for provider writes until that exists. Do not acknowledge a provider write as process-death-safe while its only copy is in RAM.

## Threading and cancellation

`DocumentsProvider.openDocument()` must return a descriptor without downloading the whole file. Map the seekable proxy callbacks directly to core operations: `onRead` to `readAt`, `onWrite` to `writeAt`, `onGetSize` to the open handle's metadata, `onFsync` to `syncLocal`, and `onRelease` to `close`. Convert core failures to Android `ErrnoException` values such as `ENOENT`, `ENOSPC`, `EROFS`, `ECANCELED`, and `EIO`.

The provider callback is synchronous while the core read/write path is async. Supply a dedicated, bounded callback `Handler` and wait for the UniFFI suspend operation only on that I/O thread. Never use the main thread, an unbounded thread per document, or a process-wide lock held across an `await`. Keep the bridge/runtime in the provider's app process so app and provider operations share the same volume state.

Pass `DocumentsProvider.openDocument()`'s `CancellationSignal` through any work performed before the descriptor is returned. The proxy callbacks do not take a per-read cancellation argument, so the bridge still needs its own operation tokens for app jobs, bounded deadlines for provider callbacks, and explicit close handling. Do not assume `onRelease` can interrupt a callback that is already blocked; verify descriptor-close cancellation behavior on the supported Android versions before promising immediate interruption. The core's volume-wide `quiesce` is for shutdown, not normal per-document cancellation.

## Process death and write durability

Use app-private internal storage for the catalog and cache; do not model a SAF URI as the core volume root (`docs/android-2.0.md:22`, `docs/android-2.0-core-audit.md:16-18`). Use a finite `staging_limit` so completed upload parts can leave the active write buffer while a large new document is still open (`crates/core/src/volume.rs:43-57`). The decided Android profile is a 2 GiB read cache and a 128 MiB RAM write buffer (`docs/android-2.0.md:66-67`), but current RAM staging is volatile and cannot meet the process-death contract on its own. Core also defaults to a 10 GiB cache and permits RAM staging up to a 4 GiB hard cap (`crates/core/src/volume.rs:36`, `101-123`); the bridge must pass explicit phone limits. Supply an Android boot identity in `VolumeConfig.boot_id`; leaving it unset disables reboot detection (`crates/core/src/volume.rs:85-88`).

Do not rely on `onRelease` or a clean Android shutdown: process death can skip both. With disk-backed staging, the core recreates upload jobs for dirty entries and requeues interrupted uploads on the next `Volume::open`. It marks an entry unverified if a write was interrupted mid-operation, and after a reboot it marks unsynced disk-backed bytes unverified when `boot_id` changes (`crates/core/src/volume.rs:653-686`, `crates/core/src/queue.rs:299-328`). Surface those entries in the app instead of overwriting them. RAM-only dirty entries follow a different path: core currently rolls them back and discards them on restart (`crates/core/src/cache.rs:1438-1486`), so a durable backing journal/spool is required before using the 128 MiB RAM buffer for provider writes. `onFsync` maps to core `flush()` for durable local staging; it does not mean Telegram has confirmed the upload. `close()` queues the data but does not fsync, and `flush()` fails rather than call RAM-only data durable (`crates/core/src/volume.rs:1062-1112`).

On startup, reopen the volume, display unverified data for explicit resolution, and resume queued uploads through the cancellable upload runner. Treat a successful local write and a remote-confirmed upload as separate states. Existing published files remain read-only; new uploads, folder creation, rename, and delete can be enabled only after the shared-drive sync contract is implemented and verified across clients (`docs/android-2.0.md:43`, `64-67`).

## Access control

Expose the provider only through Android's document/content URI contract. Use narrow URI grants for selected documents or trees; do not expose the app-private database/cache path or grant the entire drive to arbitrary callers. Keep published documents read-only; advertise upload/write capability only for a new unpublished document and only when the caller's grant, requested mode, login state, and completed sync gate permit it. If the optional app lock is enabled, provider access must honor the same unlock state as the app. Map internal errors to sanitized caller-visible errors and keep Telegram/session data out of logs.

## Build order

Steps 2 and 3 are partly done: the ID-based operations and the UniFFI crate, with the Telegram-backed drive registry, exist and build for both ABIs; the durable spool does not, and the app does not use the registry yet.

1. **Freeze the bridge contract.** Set document-ID encoding, provider modes, local-fsync meaning, URI grant policy, read-only/write gating, and the API 29 floor.
2. **Add the missing core facade.** Add ID-based recovery operations (open/create/rename/delete exist), and a durable backing spool for the bounded 128 MiB RAM working set. Add regression tests with temporary directories and fake `RemoteStorage`; prove the process-kill case before exposing successful writes to Android. Do not add Android framework types to core.
3. **Add the UniFFI crate.** Wrap the concrete Telegram-backed volume, Tokio runtime, FFI error enum, and Kotlin-safe document/file objects. Cross-compile the bridge for `arm64-v8a` and `armeabi-v7a` before building UI.
4. **Build provider read access first.** Implement roots, document/child queries, opaque IDs, and proxy PFD reads. Verify seek, EOF, remote-range reads, cancellation/deadline behavior, URI grants, and error-to-errno mapping from a separate test app.
5. **Add streamed uploads through the provider.** Implement create-document and write modes for new unpublished files only, plus truncate, fsync, close, write-gating, and upload status. Keep existing published files read-only. Verify no whole-file buffering and that the 128 MiB RAM working set has durable backing before acknowledging writes.
6. **Prove restart recovery.** Kill the Android process during a range read, during a write callback, after a completed write but before fsync, and after fsync. Reopen the bridge, confirm queued uploads resume, and confirm interrupted writes appear as unverified rather than being dropped or uploaded blindly. This gate must fail against the current volatile-only RAM staging behavior until durable backing is added.
7. **Run the device/ABI acceptance gate.** Cover API 29 with an emulator using the A02 profile, including its 32-bit ABI, plus the approved physical test device. No physical A02 is available. Include read-only remote files, simultaneous readers, random seeks, large streams, canceled transfers, low disk/RAM, revoked URI grants, process death, reboot recovery, and the shared-drive write gate.

## References

- [Android `DocumentsProvider`](https://developer.android.com/reference/android/provider/DocumentsProvider)
- [Android `StorageManager.openProxyFileDescriptor`](https://developer.android.com/reference/android/os/storage/StorageManager)
- [Android `ProxyFileDescriptorCallback`](https://developer.android.com/reference/android/os/ProxyFileDescriptorCallback)
- [UniFFI async/future support](https://mozilla.github.io/uniffi-rs/latest/futures.html)
- [UniFFI async runtime integration](https://mozilla.github.io/uniffi-rs/latest/internals/async-overview.html)
