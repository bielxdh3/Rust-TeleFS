package io.github.bielxdh3.telefs.upload

import uniffi.telefs_android_bridge.Upload
import uniffi.telefs_android_bridge.UploadState

private val SENDABLE = setOf(UploadState.QUEUED, UploadState.SENDING)
private val STOPPED = setOf(UploadState.PAUSED, UploadState.PAUSING, UploadState.FAILED)

/** Invented uploads that advance by [step] bytes a second, standing in for the bridge. */
class FakeUploadExecutor(
    private val step: Long = 6_700_000,
    private val sleep: suspend (Long) -> Unit,
) : UploadExecutor {
    // The service sends off the main thread while the screen acts on it.
    @Volatile private var files = listOf<Upload>()
    private var lastId = 0
    // The bridge's queue belongs to one drive; this one holds every drive's.
    @Volatile private var drives = mapOf<ULong, Int?>()

    /** Queues an invented file and returns its id. */
    @Synchronized
    fun add(name: String, size: Long, drive: Int? = null): Int {
        val id = ++lastId
        drives = drives + (id.toULong() to drive)
        files = files + Upload(id.toULong(), ByteArray(16), name, size.toULong(), 0uL, UploadState.QUEUED)
        return id
    }

    /** The drive an upload was queued on. */
    fun driveOf(id: Int) = drives[id.toULong()]

    /** Makes one fail, which invented data never does by itself. */
    fun fail(id: ULong) = change({ it.id == id }) { it.copy(state = UploadState.FAILED) }

    /** One second of sending: the first file that can be sent advances. */
    fun step() {
        val id = start() ?: return
        advance(id)
    }

    private fun start(): ULong? {
        val id = files.firstOrNull { it.state in SENDABLE }?.id ?: return null
        change({ it.id == id && it.state in SENDABLE }) { it.copy(state = UploadState.SENDING) }
        return id
    }

    // It may have been paused meanwhile.
    private fun advance(id: ULong) = change({ it.id == id && it.state == UploadState.SENDING }) {
        val sent = minOf(it.size, it.bytesSent + step.toULong())
        it.copy(bytesSent = sent, state = if (sent == it.size) UploadState.CONFIRMED else it.state)
    }

    override fun uploads() = files

    override suspend fun runUploads(maySend: () -> Boolean): Boolean {
        try {
            while (true) {
                if (!maySend()) return false
                val id = start() ?: return true
                sleep(1_000)
                if (!maySend()) return false
                advance(id)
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

    override fun pause(upload: Upload) =
        change({ it.id == upload.id && it.state in SENDABLE }) { it.copy(state = UploadState.PAUSED) }

    override fun resume(upload: Upload) =
        change({ it.id == upload.id && it.state in STOPPED }) { it.copy(state = UploadState.QUEUED) }

    @Synchronized
    override fun cancel(upload: Upload) {
        files = files.filterNot { it.id == upload.id && it.state != UploadState.CONFIRMED }
    }

    @Synchronized
    private fun change(which: (Upload) -> Boolean, how: (Upload) -> Upload) {
        files = files.map { if (which(it)) how(it) else it }
    }
}
