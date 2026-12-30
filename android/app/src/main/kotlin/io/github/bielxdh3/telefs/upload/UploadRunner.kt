package io.github.bielxdh3.telefs.upload

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull

/** The decisions of [UploadService], apart from Android so that they can be tested. */
class UploadRunner(
    private val executor: UploadExecutor,
    private val policy: UploadPolicy,
    private val now: () -> Long,
    private val sleep: suspend (Long) -> Unit,
    private val scope: CoroutineScope,
    private val screen: Screen,
    private val io: CoroutineDispatcher = Dispatchers.IO,
    private val tick: suspend (Long) -> Unit = { delay(it) },
) {
    interface Screen {
        fun update(notice: Notice)

        /** The sending is over; null: an error ended it, or a button found no queue to act on. */
        fun end(notice: Notice?, startId: Int)

        /** The system's time is up. [unsent]: some edits are only in memory. */
        fun timedOut(unsent: Boolean)
    }

    private var sending: Job? = null
    private var loop: UploadLoop? = null
    private var lastStart = 0
    private var acting = 0

    /** The last notice read: what there is to show before the queue is read off the main thread. */
    var last = Notice(Phase.Sending, 0, 0)
        private set

    /** [action]: the notification button tapped, if any. */
    fun start(startId: Int, action: String?) {
        lastStart = startId
        acting++
        scope.launch {
            val read = try {
                show(action)
            } finally {
                acting--
            }
            if (sending?.isActive == true) {
                loop?.wake()
            } else if (action != null && read && last.left == 0) {
                // Left behind by a process that died: "done" would be untrue, so say to open the app.
                screen.end(null, lastStart)
            } else {
                val next = UploadLoop(executor, policy, now, sleep, io)
                loop = next
                sending = scope.launch { send(next) }
            }
        }
    }

    /** False: the queue could not be read. */
    private suspend fun show(action: String?): Boolean {
        var read = false
        try {
            last = act(executor, action, io)
            read = true
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (failure: Exception) {
            // The last notice stays, with its button; the sending deals with the queue.
        }
        if (last.phase == Phase.Sending && policy.holds()) last = last.copy(phase = Phase.Waiting)
        screen.update(last)
        return read
    }

    private suspend fun send(loop: UploadLoop) {
        val ticker = scope.launch {
            var idle = 0
            while (true) {
                tick(1_000)
                // With nothing on its way there is no progress to show: read once a minute.
                if (last.phase == Phase.Sending || ++idle % (if (policy.holds()) 5 else 60) == 0) show(null)
            }
        }
        var end: Notice?
        try {
            do {
                end = try {
                    loop.run()
                } catch (cancelled: CancellationException) {
                    throw cancelled
                } catch (failure: Exception) {
                    null
                }
                // A button tapped while the loop was ending runs it again.
            } while (loop.woken())
        } finally {
            ticker.cancel()
        }
        // A start still being handled sends again: stopping now would drop it.
        if (acting > 0) return
        screen.end(end, lastStart)
    }

    fun timeout() {
        val job = sending
        val at = lastStart
        job?.cancel()
        scope.launch {
            // Asked first: stopping may take longer than the system allows.
            val unsent = withContext(io) { executor.holdsUnsent() }
            withTimeoutOrNull(3_000) {
                job?.join()
                withContext(io) { executor.stopQuietly() }
            }
            // A start meanwhile was accepted by the system: leave its sending alone.
            if (lastStart == at) screen.timedOut(unsent)
        }
    }
}
