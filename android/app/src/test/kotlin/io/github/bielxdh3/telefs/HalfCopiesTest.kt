package io.github.bielxdh3.telefs

import java.io.ByteArrayInputStream
import java.io.IOException
import java.io.InputStream
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Test
import uniffi.telefs_android_bridge.Cancellation
import uniffi.telefs_android_bridge.Drive as RemoteDrive
import uniffi.telefs_android_bridge.Node
import uniffi.telefs_android_bridge.NodeKind
import uniffi.telefs_android_bridge.NoHandle
import uniffi.telefs_android_bridge.OpenFile
import uniffi.telefs_android_bridge.Upload
import uniffi.telefs_android_bridge.UploadState

private class Notes : HalfCopies {
    val held = mutableSetOf<Long>()

    override fun begin(drive: String, node: Long) {
        held += node
    }

    override fun end(drive: String, node: Long) {
        held -= node
    }

    override fun left(drive: String) = held.toList()
}

/** No Robolectric: this one loads the bridge. */
class HalfCopiesTest {
    private val notes = Notes()
    private val sizes = mutableMapOf<Long, Long>()
    private val states = mutableMapOf<Long, UploadState>()
    private val purged = mutableListOf<Long>()
    private var whileWriting: () -> Unit = {}

    private val remote = object : RemoteDrive(NoHandle) {
        override fun stat(id: ULong) = node(id.toLong())

        override fun uploads(dayStartMs: Long) = states.map { (id, state) ->
            Upload(id.toULong(), ByteArray(16), "f$id", 1uL, 0uL, state)
        }

        override fun purge(id: ULong) {
            purged += id.toLong()
        }

        override fun createFile(parent: ULong, name: String) = object : OpenFile(NoHandle) {
            override fun stat() = node(9)

            override suspend fun writeAt(offset: ULong, data: ByteArray, cancel: Cancellation) = whileWriting()

            override fun closeFile() = Unit

            override fun close() = Unit
        }
    }

    private fun node(id: Long) = Node(id.toULong(), 1uL, "f$id", NodeKind.FILE, (sizes[id] ?: 0).toULong(), 0L)

    private val repository by lazy {
        BridgeRepository(FakeRegistry(FakeDrive()).apply { current = remote }, NoKeys, halfCopies = notes)
            .also { it.create("TeleFS") }
    }

    private fun open() = repository.open(repository.drives.single(), null)

    @Test
    fun aCopyIsNotedWhileItIsWrittenAndForgottenAfterwards() = runBlocking<Unit> {
        open()
        var noted = emptySet<Long>()
        whileWriting = { noted = notes.held.toSet() }

        repository.destination().add(null, "a.zip", ByteArrayInputStream(ByteArray(3)))

        assertEquals(setOf(9L), noted)
        assertEquals(emptySet<Long>(), notes.held)
    }

    @Test
    fun aCopyThatFailsIsRemovedAndForgotten() = runBlocking<Unit> {
        open()
        val broken = object : InputStream() {
            override fun read(): Int = throw IOException("gone")

            override fun read(b: ByteArray, off: Int, len: Int): Int = throw IOException("gone")
        }

        runCatching { repository.destination().add(null, "a.zip", broken) }

        assertEquals(listOf(9L), purged)
        assertEquals(emptySet<Long>(), notes.held)
    }

    @Test
    fun whatAKilledProcessLeftHalfWrittenIsRemovedWhenTheDriveOpens() {
        // Never closed: held as unverified. Empty and unknown to the queue: nothing was written.
        notes.held += listOf(3L, 4L)
        states[3L] = UploadState.UNVERIFIED
        sizes[3L] = 100

        open()

        assertEquals(listOf(3L, 4L), purged)
        assertEquals(emptySet<Long>(), notes.held)
    }

    @Test
    fun aCopyThatWasClosedBeforeTheProcessDiedStays() {
        notes.held += listOf(5L, 6L)
        states[5L] = UploadState.QUEUED
        sizes[5L] = 10
        // Sent and gone from the queue.
        sizes[6L] = 10

        open()

        assertEquals(emptyList<Long>(), purged)
        assertEquals(emptySet<Long>(), notes.held)
    }
}
