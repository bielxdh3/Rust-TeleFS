package io.github.bielxdh3.telefs.upload

import java.time.Instant
import java.time.LocalTime
import java.time.ZoneId
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.telefs_android_bridge.BridgeException
import uniffi.telefs_android_bridge.Cancellation
import uniffi.telefs_android_bridge.Drive
import uniffi.telefs_android_bridge.NoHandle
import uniffi.telefs_android_bridge.Upload
import uniffi.telefs_android_bridge.UploadGate
import uniffi.telefs_android_bridge.UploadState

/** Records the cancel, which the real object gives no way to ask about. */
private class SpyCancellation : Cancellation(NoHandle) {
    val cancelled = CompletableDeferred<Unit>()
    var closed = false

    override fun cancel() {
        cancelled.complete(Unit)
    }

    override fun close() {
        closed = true
    }
}

private val upload = Upload(7uL, ByteArray(16) { 3 }, "a", 10uL, 0uL, UploadState.QUEUED)

private class FakeDrive(private val pass: suspend (UploadGate) -> Boolean = { it.maySend() }) : Drive(NoHandle) {
    val calls = mutableListOf<String>()
    var thread: Thread? = null

    override suspend fun runUploads(gate: UploadGate, cancel: Cancellation): Boolean {
        thread = Thread.currentThread()
        return pass(gate)
    }

    override suspend fun stopUploads(): ULong {
        thread = Thread.currentThread()
        return 2uL
    }

    override fun uploads(dayStartMs: Long): List<Upload> {
        calls += "uploads $dayStartMs"
        return listOf(upload)
    }

    override fun ramOnlyUploads() = 4uL

    override fun nextUploadDue(): Long? = 99L

    override fun pauseAllUploads(): ULong = 1uL.also { calls += "pauseAll" }

    override fun resumeAllUploads(): ULong = 1uL.also { calls += "resumeAll" }

    override fun retryFailedUploads(): ULong = 1uL.also { calls += "retryFailed" }

    override fun pauseUpload(id: ULong, publicationId: ByteArray) = record("pause", id, publicationId)

    override fun resumeUpload(id: ULong, publicationId: ByteArray) = record("resume", id, publicationId)

    override fun cancelUpload(id: ULong, publicationId: ByteArray) = record("cancel", id, publicationId)

    private fun record(what: String, id: ULong, publication: ByteArray): Boolean {
        calls += "$what $id ${publication.first()}"
        return true
    }
}

private fun executor(drive: FakeDrive, cancel: SpyCancellation = SpyCancellation()) =
    BridgeUploadExecutor(drive, dayStart = { 5L }, newCancellation = { cancel }, pollMs = 10)

class BridgeUploadExecutorTest {
    @Test
    fun queueCallsReachTheDrive() {
        val drive = FakeDrive()
        val executor = executor(drive)

        assertEquals(listOf(upload), executor.uploads())
        executor.pauseAll()
        executor.resumeAll()
        executor.retryFailed()
        executor.pause(upload)
        executor.resume(upload)
        executor.cancel(upload)

        assertEquals(4L, executor.ramOnlyUploads())
        assertEquals(99L, executor.nextUploadDue())
        assertEquals(
            listOf("uploads 5", "pauseAll", "resumeAll", "retryFailed", "pause 7 3", "resume 7 3", "cancel 7 3"),
            drive.calls,
        )
    }

    @Test
    fun todayStartsAtLocalMidnight() {
        val start = Instant.ofEpochMilli(startOfToday()).atZone(ZoneId.systemDefault())

        assertEquals(LocalTime.MIDNIGHT, start.toLocalTime())
    }

    @Test
    fun blockingCallsLeaveTheCallersThread() {
        val main = Executors.newSingleThreadExecutor()
        try {
            runBlocking(main.asCoroutineDispatcher()) {
                val caller = Thread.currentThread()
                val drive = FakeDrive()
                val executor = executor(drive)

                assertTrue(executor.runUploads { true })
                assertTrue(drive.thread != caller)
                assertEquals(2L, executor.stopUploads())
                assertTrue(drive.thread != caller)
            }
        } finally {
            main.shutdown()
        }
    }

    @Test
    fun aRefusedPassSendsNothing() = runBlocking {
        val cancel = SpyCancellation()

        assertFalse(executor(FakeDrive(), cancel).runUploads { false })
        assertTrue(cancel.closed)
    }

    @Test
    fun cancellingTheCoroutineCancelsTheBridgeAndWaitsForThePass() = runBlocking {
        withTimeout(5_000) {
            val cancel = SpyCancellation()
            val started = CompletableDeferred<Unit>()
            var requeued = false
            val drive = FakeDrive {
                started.complete(Unit)
                cancel.cancelled.await()
                delay(50)
                requeued = true
                true
            }
            val job = launch { executor(drive, cancel).runUploads { true } }
            started.await()

            job.cancel()
            job.join()

            assertTrue(cancel.cancelled.isCompleted)
            assertTrue(requeued)
            assertTrue(cancel.closed)
        }
    }

    @Test
    fun aRefusalDuringAPassCancelsIt() = runBlocking {
        withTimeout(5_000) {
            val cancel = SpyCancellation()
            val allowed = AtomicBoolean(true)
            val drive = FakeDrive {
                allowed.set(false)
                cancel.cancelled.await()
                true
            }

            assertFalse(executor(drive, cancel).runUploads { allowed.get() })
        }
    }

    @Test
    fun aFailedPassIsReported() {
        val drive = FakeDrive { throw BridgeException.Failed("network", null) }

        assertThrows(BridgeException.Failed::class.java) { runBlocking { executor(drive).runUploads { true } } }
    }
}
