package io.github.bielxdh3.telefs.upload

import uniffi.telefs_android_bridge.Upload

/**
 * What the upload service drives: the upload calls of the bridge's `Drive`, so that the real one
 * can replace [FakeUploadExecutor] without touching the service.
 */
interface UploadExecutor {
    /** `Drive.uploads`: every unfinished upload, and today's confirmed ones. */
    fun uploads(): List<Upload>

    /**
     * `Drive.run_uploads`: one pass over every job that is due. Cancelling the coroutine must cancel
     * the bridge's `Cancellation`, which requeues what was on its way. False: [maySend] said no, or the drive is held.
     */
    suspend fun runUploads(maySend: () -> Boolean): Boolean

    /** `Drive.stop_uploads`: how many files have edits only in memory. */
    suspend fun stopUploads(): Long

    /** `Drive.ram_only_uploads`: how many files have edits only in memory. Stops nothing. */
    fun ramOnlyUploads(): Long

    /** `Drive.next_upload_due`, in unix milliseconds. */
    fun nextUploadDue(): Long?

    fun pauseAll()

    /** `Drive.resume_all_uploads`: every paused upload. */
    fun resumeAll()

    fun retryFailed()

    /** `Drive.pause_upload`. */
    fun pause(upload: Upload)

    /** `Drive.resume_upload`: a paused or failed one. */
    fun resume(upload: Upload)

    /** `Drive.resolve_unverified`. */
    fun resolve(upload: Upload, keep: Boolean) = Unit

    /** `Drive.cancel_upload`. */
    fun cancel(upload: Upload)
}

/** The app's own conditions for sending. */
fun interface UploadPolicy {
    fun maySend(): Boolean

    /** Held back by a condition that clears by itself: the service then waits for it. */
    fun holds(): Boolean = false
}
