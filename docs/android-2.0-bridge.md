# Android 2.0 bridge and DocumentsProvider

**Status:** architecture plan. This file describes the Rust/Kotlin boundary and the Android file descriptor contract; it adds no Android code.

## Decision

Keep `telefs-core` platform-neutral and add a narrow UniFFI crate for Android. The Kotlin `DocumentsProvider` should return a seekable proxy file descriptor backed by core range operations. A pipe only supports sequential access, while a full local copy would duplicate large remote files and delay first access. Android's `StorageManager.openProxyFileDescriptor()` is intended for seekable files backed by network or cloud storage and passes offsets to `ProxyFileDescriptorCallback` methods ([StorageManager API](https://developer.android.com/reference/android/os/storage/StorageManager), [callback API](https://developer.android.com/reference/android/os/ProxyFileDescriptorCallback)).

The product floor is Android 10 (API 29), so the proxy descriptor API introduced in API 26 is available. Keep the provider in the app's normal process and share one bridge/session instance between the app and provider. Do not open the same catalog independently in a provider-only process.

## DocumentsProvider to core contract

Use opaque document IDs backed by persistent core `NodeId`s, not virtual paths. The catalog documents stable node IDs and each `Node` includes its ID and parent ID (`crates/core/src/catalog.rs:1-34`). Android accepts a string document ID, so the bridge should encode and validate the numeric ID internally.

| Android operation | Bridge/core operation | Current state |
| --- | --- | --- |
| `queryRoots`, `queryDocument` | Return root and `Node` metadata | `stat_id` is available; `Node` has name, kind, size, times, and read-only state (`crates/core/src/volume.rs:845-857`, `crates/core/src/catalog.rs:19-34`). Kotlin derives MIME type from the name and falls back to `application/octet-stream`; MIME type is not core metadata. |
| `queryChildDocuments` | List children by parent document ID | `list_id` is available (`crates/core/src/volume.rs:854-857`). |
| `openDocument("r")` | Open by stable node ID; expose size and `readAt(offset, length)` | `read` already supports random offsets and EOF-short reads; `read_cancellable` accepts a per-read token (`crates/core/src/volume.rs:1204-1271`). Core has no `open_file_id` yet; `open_file` accepts a path (`crates/core/src/volume.rs:1054-1060`). |
| `onGetSize` | Return current size for the opened handle | `fstat(handle)` already returns its `Node` metadata (`crates/core/src/volume.rs:913-915`). |
| `createDocument` | Create a new file or folder by parent ID and return the new document ID | Catalog create/mkdir accept parent IDs, while `Volume::create` and `mkdir` are path-facing (`crates/core/src/catalog.rs:425-430`, `crates/core/src/volume.rs:806-815`, `1042-1052`). Add ID-based `Volume` methods. |
| `openDocument("w"/"rw")` | Open a newly created, unpublished file and stream callback buffers to it | Core writes by offset and supports staging limits/backpressure (`crates/core/src/volume.rs:43-75`, `1273-1347`), but the provider must reject writes to published files. There is no per-operation cancellation token. |
| Truncate mode | `truncate(length)` on the opened file | `truncate` exists and extends with zeros or drops the tail (`crates/core/src/volume.rs:1365-1369`). It has no per-operation cancellation token. |
| `onFsync` | Flush the current file locally | `flush` makes disk-backed staged bytes durable and queues upload; it does not wait for remote confirmation (`crates/core/src/volume.rs:1082-1112`). |
| `onRelease` | Close the bridge handle | `close` releases the handle and queues dirty data, but does not fsync (`crates/core/src/volume.rs:1062-1080`). |
| `renameDocument`, `deleteDocument` | Rename/move or delete by node ID | Catalog mutations already accept IDs (`crates/core/src/catalog.rs:445-473`), but the `Volume` facade exposes these operations by path (`crates/core/src/volume.rs:919-986`). Add ID-based `Volume` methods so cache invalidation, tombstones, and upload cancellation remain inside the volume boundary. |

Android's `openDocument()` accepts modes and an opening `CancellationSignal`. A proxy descriptor supplies `onGetSize`, `onRead(offset, size)`, `onWrite(offset, size)`, `onFsync`, and `onRelease`; reads must fill the requested size unless EOF is reached. Map the requested mode to an explicit open policy, truncate when the requested mode requires it, and reject unsupported modes instead of silently treating them as read/write ([DocumentsProvider API](https://developer.android.com/reference/android/provider/DocumentsProvider), [proxy callback](https://developer.android.com/reference/android/os/ProxyFileDescriptorCallback)).

For writes, pass each Android callback buffer to core and return only after core accepts that range or returns an error. Never concatenate a complete document in Kotlin or Rust memory. For picker-based import, Kotlin can read the selected `ContentResolver` stream in bounded chunks and send those chunks through the same write-at path. The existing `import_file` API opens a local `Path` and cannot consume a pipe or SAF descriptor directly (`crates/core/src/volume/import.rs:116-159`).

## UniFFI surface

Add a small `crates/android-bridge` crate that owns a concrete `RemoteStorage` implementation, a `Volume` instantiated with that implementation, the Tokio runtime, and the FFI-safe error conversion. Generate Kotlin bindings and an Android `.so` from this crate; do not expose `Volume<S>`'s generic parameter, Tokio types, `Handle`'s numeric representation, or raw `CoreError` variants to Kotlin. The workspace has no UniFFI dependency or Android/Kotlin module today (`Cargo.toml:1-3`, `crates/core/Cargo.toml:10-22`, `crates/core/src/lib.rs:1-15`, `docs/android-2.0.md:3-7`).

Keep the exported API small:

- `AndroidVolume`: root lookup, `stat`, `listChildren`, ID-based `createFile`, `createDirectory`, `rename`, and `delete`; startup recovery status; and upload-drain controls for the app service.
- `DocumentInfo`: opaque `id`, `parentId`, `name`, `isDirectory`, `size`, `modifiedAtMs`, and `readOnly`.
- `ReadDocument`: `size()`, async `readAt(offset, maxLength)`, and idempotent `close()` for any readable document.
- `NewDocumentUpload`: async `writeAt(offset, bytes)`, async `truncate(length)`, `syncLocal()`, and idempotent `close()`. Construct it only from `createFile` or by resuming an unpublished file after explicit recovery resolution; never allow it to edit a published file in place.
- `Cancellation`: an opaque, per-operation token with `cancel()`. Read, write, truncate, and upload work must accept a token where cancellation can interrupt waiting.
- `BridgeErrorCode`: stable error categories mapped from `ErrorKind`, preserving transient versus permanent storage failures, plus a sanitized message. Do not expose Rust debug strings or paths (`crates/core/src/error.rs:57-80`, `128-154`).

Use strings for Android document IDs even though core IDs are `u64`; this preserves the opaque `String` contract expected by `DocumentsProvider` without exposing path syntax. A read or upload object should own one core handle and release it once. A wrapper-level atomic closed flag can make `close()` idempotent while surfacing the first close error. Gate `NewDocumentUpload` on the file remaining unpublished (`Node.version == 0`); published documents stay read-only to provider callers, consistent with the first-release no-in-place-edit decision (`docs/android-2.0.md:64-67`).

UniFFI supports async Rust exports as Kotlin `suspend` calls. Its async future is normally polled by the foreign runtime; because core uses Tokio APIs, keep one long-lived Tokio runtime in `AndroidVolume` and bridge each core future through `Runtime::spawn` rather than assuming UniFFI creates a Tokio runtime ([UniFFI async support](https://mozilla.github.io/uniffi-rs/latest/futures.html), [runtime integration](https://mozilla.github.io/uniffi-rs/latest/internals/async-overview.html)).

## Missing core support

1. **Stable-ID volume operations.** `stat_id` and `list_id` exist, but files and directories cannot currently be opened by ID through `Volume`; `create`, `rename`, and `delete` are path-facing. Add ID-based facade methods that preserve the current volume checks and side effects. The provider must not reconstruct paths from a stale URI after a rename.
2. **Per-operation write cancellation.** `read_cancellable` exists, but writes and truncates only stop through volume-wide `quiesce` (`crates/core/src/volume.rs:1173-1189`, `1258-1271`, `1273-1369`). Add token-aware write and truncate methods so one closed descriptor or canceled app operation does not quiesce all users. Cancellation must leave any accepted dirty bytes recoverable and must never silently discard them.
3. **FFI-safe errors and lifetime.** `CoreError` includes Rust I/O and database errors and is not a Kotlin contract. Convert `ErrorKind` to a stable bridge enum, keep details sanitized, and give each opened descriptor one explicit close/cancel lifecycle.
4. **Stream convenience.** There is no generic `AsyncRead`/`Read` import entry point; `import_file` requires a local file. A new stream-import API is optional for this bridge because repeated bounded `writeAt` calls already handle SAF input without whole-file buffering.
5. **Recovery by ID.** Core already restores dirty upload jobs during `Volume::open` and exposes `unverified()`/`resolve_unverified()` (`crates/core/src/volume.rs:653-686`, `2826-2855`; `crates/core/src/queue.rs:299-328`). `resolve_unverified` is path-based. Expose recovery rows by document ID and an ID-based resolution method so the app can present uncertain edits after a process restart.
6. **Durable RAM staging.** The product profile calls for a 128 MiB RAM write buffer (`docs/android-2.0.md:66-67`), but current `memory_staging` is volatile. On restart, `recover_volatile_entries()` restores the published size, removes the upload job, and discards the volatile bytes (`crates/core/src/cache.rs:1438-1486`). `persist_pending_writes_to_disk()` can spill RAM data to disk during normal operation or shutdown, but Android can kill the process before that call runs (`crates/core/src/volume.rs:1165-1170`). Add a durable backing journal/spool beneath the bounded RAM working set, or use disk-backed staging for provider writes until that exists. Do not acknowledge a provider write as process-death-safe while its only copy is in RAM.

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

1. **Freeze the bridge contract.** Set document-ID encoding, provider modes, local-fsync meaning, URI grant policy, read-only/write gating, and the API 29 floor.
2. **Add the missing core facade.** Add ID-based open/create/rename/delete/recovery operations, per-operation cancellation for writes/truncates, and a durable backing spool for the bounded 128 MiB RAM working set. Add regression tests with temporary directories and fake `RemoteStorage`; prove the process-kill case before exposing successful writes to Android. Do not add Android framework types to core.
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
