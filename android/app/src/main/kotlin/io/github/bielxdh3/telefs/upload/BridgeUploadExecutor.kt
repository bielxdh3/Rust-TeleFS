package io.github.bielxdh3.telefs.upload

import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import uniffi.telefs_android_bridge.Cancellation
import uniffi.telefs_android_bridge.DriveInterface
import uniffi.telefs_android_bridge.Upload

internal fun startOfToday(): Long = TODO()

/** [UploadExecutor] over one open drive of the bridge. */
class BridgeUploadExecutor(
    private val drive: DriveInterface,
    private val dayStart: () -> Long = ::startOfToday,
    private val newCancellation: () -> Cancellation = { Cancellation() },
    private val pollMs: Long = 1_000,
    private val io: CoroutineDispatcher = Dispatchers.IO,
) : UploadExecutor {
    override fun uploads(): List<Upload> = TODO()

    override suspend fun runUploads(maySend: () -> Boolean): Boolean = TODO()

    override suspend fun stopUploads(): Long = TODO()

    override fun ramOnlyUploads(): Long = TODO()

    override fun nextUploadDue(): Long? = TODO()

    override fun pauseAll(): Unit = TODO()

    override fun resumeAll(): Unit = TODO()

    override fun retryFailed(): Unit = TODO()

    override fun pause(upload: Upload): Unit = TODO()

    override fun resume(upload: Upload): Unit = TODO()

    override fun cancel(upload: Upload): Unit = TODO()
}
