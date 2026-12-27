package io.github.bielxdh3.telefs.upload

import java.time.LocalDate
import java.time.ZoneId
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.async
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.telefs_android_bridge.Cancellation
import uniffi.telefs_android_bridge.DriveInterface
import uniffi.telefs_android_bridge.Upload
import uniffi.telefs_android_bridge.UploadGate

/** Local midnight, in unix milliseconds: where "confirmed today" begins. */
internal fun startOfToday(): Long =
    LocalDate.now().atStartOfDay(ZoneId.systemDefault()).toInstant().toEpochMilli()

/**
 * [UploadExecutor] over one open drive of the bridge. The calls that are not `suspend` read and
 * write the disk: as with any executor, make them off the main thread.
 */
class BridgeUploadExecutor(
    private val drive: DriveInterface,
    private val dayStart: () -> Long = ::startOfToday,
    private val newCancellation: () -> Cancellation = { Cancellation() },
    private val pollMs: Long = 1_000,
    private val io: CoroutineDispatcher = Dispatchers.IO,
) : UploadExecutor {
    override fun uploads(): List<Upload> = drive.uploads(dayStart())

    override suspend fun runUploads(maySend: () -> Boolean): Boolean = withContext(io) {
        newCancellation().use { cancel -> pass(maySend, cancel) }
    }

    /** Cancelling a coroutine does not reach Rust: [cancel] does, and the pass is then awaited. */
    private suspend fun pass(maySend: () -> Boolean, cancel: Cancellation): Boolean = coroutineScope {
        var refused = false
        val gate = object : UploadGate {
            override fun maySend() = maySend()
        }
        val sending = async { withContext(NonCancellable) { runCatching { drive.runUploads(gate, cancel) } } }
        // The bridge asks the gate only before a pass: a change during one has to cancel it.
        val watching = launch {
            while (maySend()) delay(pollMs)
            refused = true
            cancel.cancel()
        }
        val result = try {
            sending.await()
        } catch (cancelled: CancellationException) {
            cancel.cancel()
            throw cancelled
        }
        watching.cancel()
        watching.join()
        !refused && result.getOrThrow()
    }

    override suspend fun stopUploads(): Long = withContext(io) { drive.stopUploads().toLong() }

    override fun ramOnlyUploads(): Long = drive.ramOnlyUploads().toLong()

    override fun nextUploadDue(): Long? = drive.nextUploadDue()

    override fun pauseAll() {
        drive.pauseAllUploads()
    }

    override fun resumeAll() {
        drive.resumeAllUploads()
    }

    override fun retryFailed() {
        drive.retryFailedUploads()
    }

    override fun pause(upload: Upload) {
        drive.pauseUpload(upload.id, upload.publicationId)
    }

    override fun resume(upload: Upload) {
        drive.resumeUpload(upload.id, upload.publicationId)
    }

    override fun resolve(upload: Upload, keep: Boolean) = drive.resolveUnverified(upload.id, keep)

    override fun cancel(upload: Upload) {
        drive.cancelUpload(upload.id, upload.publicationId)
    }
}
