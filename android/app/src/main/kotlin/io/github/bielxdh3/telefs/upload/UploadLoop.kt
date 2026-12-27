package io.github.bielxdh3.telefs.upload

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.selects.select
import kotlinx.coroutines.withContext
import uniffi.telefs_android_bridge.Upload
import uniffi.telefs_android_bridge.UploadState

enum class Phase { Sending, Paused, Waiting, Failed, Done }

/** What the notification says. [left] counts the files not yet confirmed. */
data class Notice(val phase: Phase, val left: Int, val percent: Int, val current: Current? = null)

/** The file the queue is on, for the notification. */
data class Current(val name: String, val size: Long, val sent: Long)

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
    fun first(vararg states: UploadState) = files.firstOrNull { it.state in states }
    val current = first(UploadState.SENDING) ?: first(UploadState.QUEUED)
        ?: first(UploadState.PAUSED, UploadState.PAUSING)
    return Notice(
        phase,
        files.count { it.state != UploadState.CONFIRMED },
        percent,
        current?.let { Current(it.name, it.size.toLong(), it.bytesSent.toLong()) },
    )
}

internal const val PAUSE = "pause"
internal const val RESUME = "resume"
internal const val RETRY = "retry"

/** Does what a notification button asks, off the caller's thread, and says where that leaves the queue. */
suspend fun act(
    executor: UploadExecutor,
    action: String?,
    io: CoroutineDispatcher = Dispatchers.IO,
): Notice = withContext(io) {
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
    private val io: CoroutineDispatcher = Dispatchers.IO,
) {
    private val wakes = Channel<Unit>(Channel.CONFLATED)

    /** Asked by the caller once [run] ended: was there a wake it has not looked at? */
    fun woken() = wakes.tryReceive().isSuccess

    /** The queue may have changed: stop waiting and look again. */
    fun wake() {
        wakes.trySend(Unit)
    }

    /** The executor's calls read and write the disk: never on the caller's thread. */
    suspend fun run(): Notice = withContext(io) { passes() }

    private suspend fun passes(): Notice {
        var passed = false
        var backoff = PAUSE_MS
        while (true) {
            // Whatever changed until now is read below; a later wake stays pending.
            wakes.tryReceive()
            try {
                var end = notice(executor.uploads())
                val due = if (end.phase == Phase.Sending) executor.nextUploadDue() else null
                if (due != null) {
                    // A pass that left work already due must not turn into a busy loop.
                    if (pause((due - now()).coerceAtLeast(if (passed) PAUSE_MS else 0))) {
                        passed = false
                        backoff = PAUSE_MS
                        continue
                    }
                    if (executor.runUploads(policy::maySend)) {
                        passed = true
                        backoff = PAUSE_MS
                        continue
                    }
                }
                if (end.phase == Phase.Sending) end = end.copy(phase = Phase.Waiting)
                // Edits held only in memory need the process: stay until they are sent. Stopping
                // cuts off what a writer has on the wire, so it waits until there are none.
                // Nor does it leave while the phone holds back what can still be sent: that goes on
                // by itself. With nothing left to send there is nothing to wait for.
                val held = end.phase == Phase.Waiting && policy.holds()
                if (!held && executor.ramOnlyUploads() == 0L && executor.stopUploads() == 0L) return end
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (failure: Exception) {
                if (!executor.holdsUnsent() && executor.stopQuietly() == 0L) throw failure
            }
            backoff = if (pause(backoff)) PAUSE_MS else (backoff * 2).coerceAtMost(MAX_PAUSE_MS)
        }
    }

    /** Sleeps [ms], or less if woken: true then. */
    private suspend fun pause(ms: Long): Boolean = coroutineScope {
        val sleeping = async { sleep(ms) }
        val woken = select {
            wakes.onReceive { true }
            sleeping.onAwait { false }
        }
        sleeping.cancel()
        woken
    }

    private companion object {
        const val PAUSE_MS = 1_000L
        const val MAX_PAUSE_MS = 60_000L
    }
}

/** True also when that cannot be told: the process is then kept, rather than lose edits. */
internal fun UploadExecutor.holdsUnsent(): Boolean = try {
    ramOnlyUploads() > 0
} catch (failure: Exception) {
    true
}

/** [UploadExecutor.stopUploads] on a path that already failed. */
internal suspend fun UploadExecutor.stopQuietly(): Long = try {
    stopUploads()
} catch (cancelled: CancellationException) {
    throw cancelled
} catch (failure: Exception) {
    0L
}
