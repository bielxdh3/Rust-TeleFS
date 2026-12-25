package io.github.bielxdh3.telefs.upload

import uniffi.telefs_android_bridge.Upload
import uniffi.telefs_android_bridge.UploadState

private val SENDABLE = setOf(UploadState.QUEUED, UploadState.SENDING)

/** Invented uploads that advance by [step] bytes a second, standing in for the bridge. */
class FakeUploadExecutor(
    private val step: Long = 6_700_000,
    private val sleep: suspend (Long) -> Unit,
) : UploadExecutor {
    private var files = listOf<Upload>()

    /** Queues an invented file. */
    fun add(name: String, size: Long) {
        val id = files.size + 1
        files = files + Upload(id.toULong(), ByteArray(16), name, size.toULong(), 0uL, UploadState.QUEUED)
    }

    override fun uploads() = files

    override suspend fun runUploads(maySend: () -> Boolean): Boolean {
        if (!maySend()) return false
        try {
            while (true) {
                val id = files.firstOrNull { it.state in SENDABLE }?.id ?: return true
                change({ it.id == id }) { it.copy(state = UploadState.SENDING) }
                sleep(1_000)
                // It may have been paused meanwhile.
                change({ it.id == id && it.state == UploadState.SENDING }) {
                    val sent = minOf(it.size, it.bytesSent + step.toULong())
                    it.copy(bytesSent = sent, state = if (sent == it.size) UploadState.CONFIRMED else it.state)
                }
            }
        } finally {
            change({ it.state == UploadState.SENDING }) { it.copy(state = UploadState.QUEUED) }
        }
    }

    override suspend fun stopUploads() = 0L

    override fun ramOnlyUploads() = 0L

    override fun nextUploadDue() = if (files.any { it.state in SENDABLE }) 0L else null

    override fun pauseAll() = change({ it.state in SENDABLE }) { it.copy(state = UploadState.PAUSED) }

    override fun resumeAll() =
        change({ it.state == UploadState.PAUSED || it.state == UploadState.PAUSING }) { it.copy(state = UploadState.QUEUED) }

    override fun retryFailed() =
        change({ it.state == UploadState.FAILED }) { it.copy(state = UploadState.QUEUED) }

    private fun change(which: (Upload) -> Boolean, how: (Upload) -> Upload) {
        files = files.map { if (which(it)) how(it) else it }
    }
}
