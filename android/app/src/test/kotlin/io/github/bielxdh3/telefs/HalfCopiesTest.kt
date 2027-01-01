package io.github.bielxdh3.telefs

import java.io.ByteArrayInputStream
import java.io.IOException
import java.io.InputStream
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Test
import uniffi.telefs_android_bridge.BridgeException
import uniffi.telefs_android_bridge.Cancellation
import uniffi.telefs_android_bridge.Drive as RemoteDrive
import uniffi.telefs_android_bridge.DriveRecord
import uniffi.telefs_android_bridge.Node
import uniffi.telefs_android_bridge.NodeKind
import uniffi.telefs_android_bridge.NoHandle
import uniffi.telefs_android_bridge.OpenFile
import uniffi.telefs_android_bridge.Upload
import uniffi.telefs_android_bridge.UploadState

private class Notes : HalfCopies {
    val held = mutableSetOf<String>()

    /** The drive of the last note. */
    var notedOn = ""

    override fun begin(drive: String, node: String) {
        notedOn = drive
        held += node
    }

    override fun end(drive: String, node: String) {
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
    private var removable = true
    private var whileWriting: () -> Unit = {}
    private var atClose: () -> Unit = {}
    private var closed = false

    /** Set once a list is restored anew: the numbers stay, what they name does not. */
    private var list = ""

    private val remote = object : RemoteDrive(NoHandle) {
        override fun stat(id: ULong) = node(id.toLong())

        override fun uid(id: ULong) = "$list$id"

        override fun byUid(uid: String): Node {
            val id = uid.removePrefix(list).toLongOrNull()?.takeIf { uid == "$list$it" }
            return id?.let { node(it) } ?: throw BridgeException.Failed("not_found", null)
        }

        override fun uploads(dayStartMs: Long) = states.map { (id, state) ->
            Upload(id.toULong(), ByteArray(16), "f$id", 1uL, 0uL, state)
        }

        override fun purge(id: ULong) {
            if (!removable) throw BridgeException.Failed("io", null)
            purged += id.toLong()
        }

        override fun createFile(parent: ULong, name: String) = object : OpenFile(NoHandle) {
            override fun stat() = node(9)

            override suspend fun writeAt(offset: ULong, data: ByteArray, cancel: Cancellation) = whileWriting()

            // As the core does: closing queues the file as whole.
            override fun closeFile() {
                closed = true
                states[9L] = UploadState.QUEUED
                atClose()
            }

            // Released without that, it is held for the person to decide.
            override fun close() {
                if (!closed) states[9L] = UploadState.UNVERIFIED
            }
        }
    }

    private fun node(id: Long) = Node(id.toULong(), 1uL, "f$id", NodeKind.FILE, (sizes[id] ?: 0).toULong(), 0L)

    private val registry by lazy { FakeRegistry(FakeDrive()).apply { current = remote } }

    private val repository by lazy {
        BridgeRepository(registry, NoKeys, halfCopies = notes).also { it.create("TeleFS") }
    }

    private fun open() = repository.open(repository.drives.first(), null)

    private val broken = object : InputStream() {
        override fun read(): Int = throw IOException("gone")

        override fun read(b: ByteArray, off: Int, len: Int): Int = throw IOException("gone")
    }

    private suspend fun add(source: InputStream = ByteArrayInputStream(ByteArray(3))) =
        repository.destination().add(null, "a.zip", source)

    @Test
    fun aCopyIsNotedWhileItIsWrittenAndForgottenAfterwards() = runBlocking<Unit> {
        open()
        var noted = emptySet<String>()
        whileWriting = { noted = notes.held.toSet() }

        add()

        assertEquals(setOf("9"), noted)
        assertEquals(emptySet<String>(), notes.held)
    }

    @Test
    fun aCopyThatFailsIsRemovedAndForgotten() = runBlocking<Unit> {
        open()

        runCatching { add(broken) }

        assertEquals(listOf(9L), purged)
        assertEquals(emptySet<String>(), notes.held)
    }

    @Test
    fun aCopyThatCouldNotBeRemovedIsNotQueuedAsWholeAndGoesNextTime() = runBlocking<Unit> {
        open()
        removable = false
        runCatching { add(broken) }
        removable = true

        open()

        assertEquals(listOf(9L), purged)
        assertEquals(emptySet<String>(), notes.held)
    }

    @Test
    fun aCopyWhoseClosingFailsAndCannotBeRemovedStaysNoted() = runBlocking<Unit> {
        open()
        removable = false
        atClose = { throw BridgeException.Failed("io", null) }

        runCatching { add() }

        assertEquals(setOf("9"), notes.held)
    }

    @Test
    fun whatAKilledProcessLeftHalfWrittenIsRemovedWhenTheDriveOpens() {
        // Never closed: held as unverified. Empty and unknown to the queue: nothing was written.
        notes.held += listOf("3", "4")
        states[3L] = UploadState.UNVERIFIED
        sizes[3L] = 100

        open()

        assertEquals(listOf(3L, 4L), purged)
        assertEquals(emptySet<String>(), notes.held)
    }

    @Test
    fun aCopyThatWasClosedBeforeTheProcessDiedStays() {
        notes.held += listOf("5", "6")
        states[5L] = UploadState.QUEUED
        sizes[5L] = 10
        // Sent and gone from the queue.
        sizes[6L] = 10

        open()

        assertEquals(emptyList<Long>(), purged)
        assertEquals(emptySet<String>(), notes.held)
    }

    /** Closing queues the file without writing it through: after a power loss the core doubts it. */
    @Test
    fun aCopyClosedJustBeforeThePowerWentStays() = runBlocking<Unit> {
        open()
        var left = emptySet<String>()
        atClose = { left = notes.held.toSet() }
        add()
        // The process died before it did anything more, and the phone started again.
        notes.held += left
        states[9L] = UploadState.UNVERIFIED
        sizes[9L] = 3

        open()

        assertEquals(emptyList<Long>(), purged)
    }

    @Test
    fun theNoteOfAProcessThatDiedNeverReachesAnotherFileWithItsNumber() = runBlocking<Unit> {
        open()
        var left = emptySet<String>()
        whileWriting = { left = notes.held.toSet() }
        add()
        // As if the process had died mid-copy and the list was then restored: 9 is somebody's empty file.
        notes.held += left
        states.clear()
        list = "r"

        open()

        assertEquals(emptyList<Long>(), purged)
        assertEquals(emptySet<String>(), notes.held)
    }

    @Test
    fun aDestinationKeptAcrossASwitchNotesItsOwnDrive() = runBlocking<Unit> {
        open()
        val into = repository.destination()
        registry.records += DriveRecord("other", "Other", 3L, 4L, false)
        repository.open(repository.drives.last(), null)

        into.add(null, "a.zip", ByteArrayInputStream(ByteArray(3)))

        assertEquals("new", notes.notedOn)
    }
}
