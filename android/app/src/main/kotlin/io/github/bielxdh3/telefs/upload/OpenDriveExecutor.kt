package io.github.bielxdh3.telefs.upload

import uniffi.telefs_android_bridge.Upload

/** The queue of whichever drive is open; nothing to send while none is. */
class OpenDriveExecutor : UploadExecutor {
    // shortcut: only the open drive's queue is sent; another's waits until it is opened again.
    @Volatile var drive: UploadExecutor? = null

    override fun uploads(): List<Upload> = drive?.uploads().orEmpty()

    override suspend fun runUploads(maySend: () -> Boolean) = drive?.runUploads(maySend) ?: true

    override suspend fun stopUploads() = drive?.stopUploads() ?: 0L

    override fun ramOnlyUploads() = drive?.ramOnlyUploads() ?: 0L

    override fun nextUploadDue() = drive?.nextUploadDue()

    override fun pauseAll() {
        drive?.pauseAll()
    }

    override fun resumeAll() {
        drive?.resumeAll()
    }

    override fun retryFailed() {
        drive?.retryFailed()
    }

    override fun pause(upload: Upload) {
        drive?.pause(upload)
    }

    override fun resume(upload: Upload) {
        drive?.resume(upload)
    }

    override fun resolve(upload: Upload, keep: Boolean) {
        drive?.resolve(upload, keep)
    }

    override fun cancel(upload: Upload) {
        drive?.cancel(upload)
    }
}
