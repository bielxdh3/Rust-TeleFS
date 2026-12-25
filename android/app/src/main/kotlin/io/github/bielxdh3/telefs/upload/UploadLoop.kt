package io.github.bielxdh3.telefs.upload

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import uniffi.telefs_android_bridge.Upload
import uniffi.telefs_android_bridge.UploadState

enum class Phase { Sending, Paused, Waiting, Failed, Done }

/** What the notification says. [left] counts the files not yet confirmed. */
data class Notice(val phase: Phase, val left: Int, val percent: Int)

fun notice(uploads: List<Upload>): Notice {
    // An unverified file waits for the user in the app: the service has nothing to do with it.
    val files = uploads.filter { it.state != UploadState.UNVERIFIED }
    fun any(vararg states: UploadState) = files.any { it.state in states }
    val phase = when {
        any(UploadState.QUEUED, UploadState.SENDING) -> Phase.Sending
        any(UploadState.PAUSED, UploadState.PAUSING) -> Phase.Paused
        any(UploadState.FAILED) -> Phase.Failed
        else -> Phase.Done
    }
    val size = files.sumOf { it.size.toLong() }
    val percent = when {
        files.isEmpty() -> 0
        size == 0L -> 100
        else -> (files.sumOf { it.bytesSent.toLong() } * 100 / size).toInt()
    }
    return Notice(phase, files.count { it.state != UploadState.CONFIRMED }, percent)
}

internal const val PAUSE = "pause"
internal const val RESUME = "resume"
internal const val RETRY = "retry"

/** Does what a notification button asks, off the caller's thread, and says where that leaves the queue. */
suspend fun act(executor: UploadExecutor, action: String?): Notice = withContext(Dispatchers.IO) {
    when (action) {
        PAUSE -> executor.pauseAll()
        RESUME -> executor.resumeAll()
        RETRY -> executor.retryFailed()
    }
    notice(executor.uploads())
}

/** Runs upload passes until there is nothing the service can send, and says why it ended. */
class UploadLoop(
    private val executor: UploadExecutor,
    private val policy: UploadPolicy,
    private val now: () -> Long,
    private val sleep: suspend (Long) -> Unit,
) {
    /** The executor's calls read and write the disk: never on the caller's thread. */
    suspend fun run(): Notice = withContext(Dispatchers.IO) { passes() }

    private suspend fun passes(): Notice {
        var passed = false
        while (true) {
            var end = notice(executor.uploads())
            val due = if (end.phase == Phase.Sending) executor.nextUploadDue() else null
            if (due != null) {
                // A pass that left work already due must not turn into a busy loop.
                sleep((due - now()).coerceAtLeast(if (passed) PAUSE_MS else 0))
                if (executor.runUploads(policy::maySend)) {
                    passed = true
                    continue
                }
            }
            if (end.phase == Phase.Sending) end = end.copy(phase = Phase.Waiting)
            // Edits held only in memory need the process: stay until they are sent.
            if (executor.stopUploads() == 0L) return end
            sleep(PAUSE_MS)
        }
    }

    private companion object {
        const val PAUSE_MS = 1_000L
    }
}
