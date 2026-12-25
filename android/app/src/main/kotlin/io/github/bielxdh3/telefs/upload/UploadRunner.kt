package io.github.bielxdh3.telefs.upload

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull

/** What the notification's buttons ask for. */
enum class Command { Pause, Resume, Retry }

/** The decisions of [UploadService], apart from Android so that they can be tested. */
class UploadRunner(
    private val executor: UploadExecutor,
    private val policy: UploadPolicy,
    private val now: () -> Long,
    private val sleep: suspend (Long) -> Unit,
    private val scope: CoroutineScope,
    private val screen: Screen,
) {
    interface Screen {
        fun update(notice: Notice)

        /** The sending is over; null: an error ended it. */
        fun end(notice: Notice?, startId: Int)

        /** The system's time is up. [unsent]: some edits are only in memory. */
        fun timedOut(unsent: Boolean)
    }

    private var sending: Job? = null
    private var loop: UploadLoop? = null
    private var lastStart = 0
    private var last = Notice(Phase.Sending, 0, 0)

    /** What to show now; the last one known if the queue cannot be read. */
    fun current(): Notice {
        try {
            last = notice(executor.uploads())
        } catch (failure: Exception) {
            // The sending deals with it.
        }
        return last
    }

    fun start(startId: Int, command: Command?) {
        lastStart = startId
        try {
            when (command) {
                Command.Pause -> executor.pauseAll()
                Command.Resume -> executor.resumeAll()
                Command.Retry -> executor.retryFailed()
                null -> {}
            }
        } catch (failure: Exception) {
            // Nothing changed: the notification keeps offering the same button.
        }
        screen.update(current())
        if (sending?.isActive == true) {
            loop?.wake()
        } else {
            val next = UploadLoop(executor, policy, now, sleep)
            loop = next
            sending = scope.launch { send(next) }
        }
    }

    private suspend fun send(loop: UploadLoop) {
        val ticker = scope.launch {
            while (true) {
                delay(1_000)
                screen.update(current())
            }
        }
        val end = try {
            loop.run()
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (failure: Exception) {
            null
        } finally {
            ticker.cancel()
        }
        screen.end(end, lastStart)
    }

    fun timeout() {
        val job = sending
        job?.cancel()
        scope.launch {
            // Asked first: stopping may take longer than the system allows.
            val unsent = executor.holdsUnsent()
            withTimeoutOrNull(3_000) {
                job?.join()
                executor.stopQuietly()
            }
            // A start meanwhile was accepted by the system: leave its sending alone.
            if (sending === job) screen.timedOut(unsent)
        }
    }
}
