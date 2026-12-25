package io.github.bielxdh3.telefs.upload

import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.yield
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.telefs_android_bridge.Upload
import uniffi.telefs_android_bridge.UploadState

private fun upload(state: UploadState, sent: Long = 0, size: Long = 100, id: Long = 1) =
    Upload(id.toULong(), ByteArray(16), "a", size.toULong(), sent.toULong(), state)

/** Each pass takes the next list; the last one stays. */
private class Script(vararg lists: List<Upload>) : UploadExecutor {
    private val rest = ArrayDeque(lists.toList())
    var passes = 0
    var due: Long? = 0
    var inMemory = ArrayDeque<Long>()
    override fun uploads() = rest.first()
    override suspend fun runUploads(maySend: () -> Boolean): Boolean {
        if (!maySend()) return false
        passes++
        if (rest.size > 1) rest.removeFirst()
        return true
    }
    override suspend fun stopUploads() = 0L
    override fun ramOnlyUploads() = inMemory.removeFirstOrNull() ?: 0L
    override fun nextUploadDue() = due
    override fun pauseAll() {}
    override fun resumeAll() {}
    override fun retryFailed() {}
    override fun pause(upload: Upload) {}
    override fun resume(upload: Upload) {}
    override fun cancel(upload: Upload) {}
}

class UploadLoopTest {
    private val sleeps = mutableListOf<Long>()

    private fun loop(executor: UploadExecutor, policy: UploadPolicy = UploadPolicy { true }) =
        UploadLoop(executor, policy, { 1_000 }, { sleeps += it })

    @Test
    fun theNoticeCountsWhatIsLeftAndSaysWhatItIsDoing() {
        val done = upload(UploadState.CONFIRMED, 100)
        assertEquals(Notice(Phase.Sending, 2, 50, Current("a", 100, 50)), notice(listOf(done, upload(UploadState.SENDING, 50), upload(UploadState.PAUSED))))
        assertEquals(Notice(Phase.Sending, 1, 0, Current("a", 100, 0)), notice(listOf(upload(UploadState.QUEUED))))
        assertEquals(Notice(Phase.Paused, 1, 0, Current("a", 100, 0)), notice(listOf(upload(UploadState.PAUSED))))
        assertEquals(Notice(Phase.Paused, 1, 0, Current("a", 100, 0)), notice(listOf(upload(UploadState.PAUSING), upload(UploadState.CONFIRMED, 0, 0))))
        assertEquals(Notice(Phase.Failed, 1, 0), notice(listOf(upload(UploadState.FAILED))))
        assertEquals(Notice(Phase.Done, 0, 100), notice(listOf(done)))
        // Waits for the user in the app: nothing for the service to do.
        assertEquals(Notice(Phase.Done, 0, 0), notice(listOf(upload(UploadState.UNVERIFIED))))
    }

    @Test
    fun itSendsUntilNothingIsLeft() = runBlocking {
        val script = Script(listOf(upload(UploadState.QUEUED)), listOf(upload(UploadState.CONFIRMED, 100)))
        assertEquals(Phase.Done, loop(script).run().phase)
        assertEquals(1, script.passes)
    }

    @Test
    fun itWaitsForTheNextDueTimeAndNeverSpins() = runBlocking {
        val queued = listOf(upload(UploadState.QUEUED))
        val script = Script(queued, queued, listOf(upload(UploadState.CONFIRMED, 100)))
        script.due = 6_000
        loop(script).run()
        assertEquals(listOf(5_000L, 5_000L), sleeps)
        sleeps.clear()
        val overdue = Script(queued, queued, listOf(upload(UploadState.PAUSED)))
        assertEquals(Phase.Paused, loop(overdue).run().phase)
        assertEquals(listOf(0L, 1_000L), sleeps)
    }

    @Test
    fun aRefusingPolicyEndsItWaiting() = runBlocking {
        val script = Script(listOf(upload(UploadState.QUEUED)))
        assertEquals(Phase.Waiting, loop(script) { false }.run().phase)
        assertEquals(0, script.passes)
    }

    @Test
    fun itStaysWhileEditsAreOnlyInMemory() = runBlocking {
        val script = Script(listOf(upload(UploadState.PAUSED)))
        script.inMemory = ArrayDeque(listOf(1L, 1L, 0L))
        assertEquals(Phase.Paused, loop(script).run().phase)
        assertEquals(listOf(1_000L, 2_000L), sleeps)
    }

    @Test
    fun theFakeSendsPausesResumesAndRequeuesOnCancel() = runBlocking {
        var block = false
        val fake = FakeUploadExecutor(step = 40) { if (block) awaitCancellation() else yield() }
        fake.add("a", 100)
        fake.add("b", 100)
        block = true
        val pass = launch(start = CoroutineStart.UNDISPATCHED) {
            fake.runUploads { true }
        }
        assertEquals(UploadState.SENDING, fake.uploads().first().state)
        pass.cancelAndJoin()
        assertEquals(UploadState.QUEUED, fake.uploads().first().state)
        fake.pauseAll()
        assertEquals(listOf(UploadState.PAUSED, UploadState.PAUSED), fake.uploads().map { it.state })
        assertEquals(null, fake.nextUploadDue())
        fake.resumeAll()
        block = false
        assertEquals(Phase.Done, loop(fake).run().phase)
        assertEquals(listOf(100uL, 100uL), fake.uploads().map { it.bytesSent })
    }

    @Test
    fun theExecutorIsNeverCalledOnTheCallersThread() = runBlocking {
        val caller = Thread.currentThread()
        val threads = mutableSetOf<Thread>()
        val fake = FakeUploadExecutor {}
        fake.add("a", 100)
        val watched = object : UploadExecutor by fake {
            fun seen() = threads.add(Thread.currentThread())
            override fun uploads() = fake.uploads().also { seen() }
            override fun pauseAll() = fake.pauseAll().also { seen() }
            override fun resumeAll() = fake.resumeAll().also { seen() }
            override suspend fun runUploads(maySend: () -> Boolean) = fake.runUploads(maySend).also { seen() }
        }
        assertEquals(Phase.Paused, act(watched, PAUSE).phase)
        assertEquals(Phase.Sending, act(watched, RESUME).phase)
        assertEquals(Phase.Done, loop(watched).run().phase)
        assertTrue(threads.isNotEmpty())
        assertFalse(caller in threads)
    }

    @Test
    fun thePassStopsSendingOnceTheConditionsNoLongerHold() = runBlocking {
        var seconds = 0
        val fake = FakeUploadExecutor(step = 10) { seconds++ }
        fake.add("a", 100)
        assertFalse(fake.runUploads { seconds < 3 })
        assertEquals(UploadState.QUEUED, fake.uploads().single().state)
        assertTrue(fake.uploads().single().bytesSent < 100uL)
    }
}
