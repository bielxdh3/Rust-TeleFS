package io.github.bielxdh3.telefs.upload

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.async
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.selects.select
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

/** Runs upload passes until there is nothing the service can send, and says why it ended. */
class UploadLoop(
    private val executor: UploadExecutor,
    private val policy: UploadPolicy,
    private val now: () -> Long,
    private val sleep: suspend (Long) -> Unit,
) {
    private val wakes = Channel<Unit>(Channel.CONFLATED)

    /** The queue may have changed: stop waiting and look again. */
    fun wake() {
        wakes.trySend(Unit)
    }

    suspend fun run(): Notice {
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
                if (executor.ramOnlyUploads() == 0L && executor.stopUploads() == 0L) {
                    // A button tapped while stopping.
                    if (wakes.tryReceive().isSuccess) continue
                    return end
                }
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (failure: Exception) {
                if (!executor.holdsUnsent() && executor.stopQuietly() == 0L) {
                    if (wakes.tryReceive().isSuccess) continue
                    throw failure
                }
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
