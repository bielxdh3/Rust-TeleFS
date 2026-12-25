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
    private var lastStart = 0

    fun current() = notice(executor.uploads())

    fun start(startId: Int, command: Command?) {
        lastStart = startId
        when (command) {
            Command.Pause -> executor.pauseAll()
            Command.Resume -> executor.resumeAll()
            Command.Retry -> executor.retryFailed()
            null -> {}
        }
        screen.update(current())
        if (sending?.isActive != true) sending = scope.launch { send() }
    }

    private suspend fun send() {
        val ticker = scope.launch {
            while (true) {
                delay(1_000)
                screen.update(current())
            }
        }
        val end = try {
            UploadLoop(executor, policy, now, sleep).run()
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
            withTimeoutOrNull(3_000) {
                job?.join()
                executor.stopUploads()
            }
            screen.timedOut(false)
        }
    }
}
