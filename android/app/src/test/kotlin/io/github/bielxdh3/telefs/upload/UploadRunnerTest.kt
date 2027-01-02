package io.github.bielxdh3.telefs.upload

import kotlin.coroutines.ContinuationInterceptor
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.job
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.yield
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.telefs_android_bridge.Upload
import uniffi.telefs_android_bridge.UploadState

private const val HOUR = 3_600_000L

private fun file(state: UploadState) =
    Upload(1uL, ByteArray(16), "a", 100uL, if (state == UploadState.CONFIRMED) 100uL else 0uL, state)

private class Queue(var state: UploadState) : UploadExecutor {
    var ram = 0L
    var due = 0L
    var passes = 0
    var stops = 0
    var broken = false
    var reads = 0
    var failPasses = 0
    var onStop: suspend () -> Unit = {}
    override fun uploads(): List<Upload> {
        check(!broken)
        reads++
        return listOf(file(state))
    }
    override suspend fun runUploads(maySend: () -> Boolean): Boolean {
        if (failPasses > 0) {
            failPasses--
            error("disk")
        }
        passes++
        state = UploadState.CONFIRMED
        ram = 0
        return true
    }
    override suspend fun stopUploads(): Long {
        stops++
        onStop()
        return ram
    }
    override fun ramOnlyUploads() = ram
    override fun nextUploadDue() = if (state == UploadState.QUEUED) due else null
    override fun pauseAll() = check(!broken)
    override fun resumeAll() {
        state = UploadState.QUEUED
    }
    override fun retryFailed() {}
    override fun pause(upload: Upload) {}
    override fun resume(upload: Upload) {}
    override fun cancel(upload: Upload) {}
}

private class Screen : UploadRunner.Screen {
    val ends = mutableListOf<Pair<Phase?, Int>>()
    val timeouts = mutableListOf<Boolean>()
    override fun update(notice: Notice) {}
    override fun end(notice: Notice?, startId: Int) {
        ends += notice?.phase to startId
    }
    override fun timedOut(unsent: Boolean) {
        timeouts += unsent
    }
}

/** Lets everything that is ready run; nothing here waits for real time. */
private suspend fun settle() = repeat(200) { yield() }

class UploadRunnerTest {
    private val sleeps = mutableListOf<Long>()
    private val screen = Screen()

    /** A sleep of an hour never ends by itself; the eighth sleep never does either. */
    private suspend fun sleep(ms: Long) {
        sleeps += ms
        if (ms >= HOUR || sleeps.size >= 8) awaitCancellation()
        yield()
    }

    private fun test(queue: Queue, body: suspend (UploadRunner) -> Unit) = runBlocking {
        val scope = CoroutineScope(coroutineContext + Job(coroutineContext.job))
        try {
            // The test's own thread stands for the disk's, so that nothing runs beside the test.
            val io = coroutineContext[ContinuationInterceptor] as CoroutineDispatcher
            body(UploadRunner(queue, { true }, { 0 }, ::sleep, scope, screen, io))
        } finally {
            scope.coroutineContext.job.cancelAndJoin()
        }
    }

    @Test
    fun theNoticeIsNotReadEverySecondWhileNothingIsSending() = runBlocking {
        val queue = Queue(UploadState.PAUSED)
        queue.ram = 1
        val scope = CoroutineScope(coroutineContext + Job(coroutineContext.job))
        val io = coroutineContext[ContinuationInterceptor] as CoroutineDispatcher
        var seconds = 0
        val runner = UploadRunner(queue, { true }, { 0 }, ::sleep, scope, screen, io) {
            seconds++
            yield()
        }
        runner.start(1, null)
        settle()
        scope.coroutineContext.job.cancelAndJoin()
        assertTrue(seconds > 100)
        assertTrue("${queue.reads} reads in $seconds seconds", queue.reads < 30)
    }

    @Test
    fun aTapWhileStoppingIsNotLost() {
        val queue = Queue(UploadState.PAUSED)
        test(queue) { runner ->
            queue.onStop = {
                queue.onStop = {}
                runner.start(2, RESUME)
            }
            runner.start(1, null)
            settle()
            assertEquals(1, queue.passes)
            assertEquals(listOf<Pair<Phase?, Int>>(Phase.Done to 2), screen.ends)
        }
    }

    @Test
    fun aTapHandledBeforeTheStopEndsRunsAnotherPass() {
        val queue = Queue(UploadState.PAUSED)
        test(queue) { runner ->
            queue.onStop = {
                queue.onStop = {}
                runner.start(2, RESUME)
                settle()
            }
            runner.start(1, null)
            settle()
            settle()
            assertEquals(1, queue.passes)
            assertEquals(listOf<Pair<Phase?, Int>>(Phase.Done to 2), screen.ends)
        }
    }

    @Test
    fun aStartCommandWakesALongWait() {
        val queue = Queue(UploadState.QUEUED)
        queue.due = HOUR
        test(queue) { runner ->
            runner.start(1, null)
            settle()
            queue.due = 0
            runner.start(2, null)
            settle()
            assertEquals(1, queue.passes)
            assertEquals(listOf<Pair<Phase?, Int>>(Phase.Done to 2), screen.ends)
        }
    }

    @Test
    fun editsInMemoryWithNothingToSendWaitLongerEachTimeAndStopNothing() {
        val queue = Queue(UploadState.PAUSED)
        queue.ram = 1
        test(queue) { runner ->
            runner.start(1, null)
            settle()
            assertEquals(listOf(1_000L, 2_000L, 4_000L, 8_000L, 16_000L, 32_000L, 60_000L, 60_000L), sleeps)
            assertEquals(0, queue.stops)
        }
    }

    @Test
    fun anErrorDoesNotAbandonEditsInMemory() {
        val queue = Queue(UploadState.QUEUED)
        queue.ram = 1
        queue.failPasses = 1
        test(queue) { runner ->
            runner.start(1, null)
            settle()
            assertEquals(1, queue.passes)
            assertEquals(listOf<Pair<Phase?, Int>>(Phase.Done to 1), screen.ends)
        }
    }

    @Test
    fun anErrorWithNothingInMemoryStopsTheUploadsBeforeEnding() {
        val queue = Queue(UploadState.QUEUED)
        queue.failPasses = 1
        test(queue) { runner ->
            runner.start(1, null)
            settle()
            assertEquals(1, queue.stops)
            assertEquals(listOf<Pair<Phase?, Int>>(null to 1), screen.ends)
        }
    }

    @Test
    fun aQueueThatCannotBeReadDoesNotCrashAStart() {
        val queue = Queue(UploadState.QUEUED)
        queue.broken = true
        test(queue) { runner ->
            runner.start(1, PAUSE)
            settle()
            assertTrue(screen.ends.size == 1)
        }
    }

    @Test
    fun theTimeoutSaysThatEditsAreStillInMemory() {
        val queue = Queue(UploadState.PAUSED)
        queue.ram = 1
        test(queue) { runner ->
            runner.start(1, null)
            settle()
            runner.timeout()
            settle()
            assertEquals(listOf(true), screen.timeouts)
        }
    }

    @Test
    fun aStartWhileTimingOutKeepsTheNewSending() {
        val queue = Queue(UploadState.QUEUED)
        queue.due = HOUR
        test(queue) { runner ->
            runner.start(1, null)
            settle()
            val stopping = CompletableDeferred<Unit>()
            queue.onStop = { stopping.await() }
            runner.timeout()
            settle()
            runner.start(2, null)
            stopping.complete(Unit)
            settle()
            assertEquals(emptyList<Boolean>(), screen.timeouts)
        }
    }
}
