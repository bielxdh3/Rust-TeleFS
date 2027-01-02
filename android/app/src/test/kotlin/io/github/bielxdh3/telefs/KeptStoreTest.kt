package io.github.bielxdh3.telefs

import java.io.FileOutputStream
import java.io.IOException
import java.nio.file.Files
import java.time.LocalDate
import kotlin.random.Random
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class KeptStoreTest {
    private val dir = Files.createTempDirectory("kept").toFile()
    private val writer = FileExporter { _, out -> FileOutputStream(out.fileDescriptor).write(1) }
    private val store = KeptStore(dir) { HeldDrive("d", writer) }

    @Test
    fun aChangeOnTheSameDayWithTheSameSizeIsNotTheCopyKept() = runBlocking {
        val file = Entry(1, "a.txt", null, false, 1, LocalDate.of(2026, 12, 29), false, changedMs = 1_000)
        store.keep("d", file)

        assertTrue(store.has("d", file))
        assertFalse(store.has("d", file.copy(changedMs = 2_000)))
    }

    private val file = Entry(1, "a.txt", null, false, 1, LocalDate.of(2026, 12, 29), false, changedMs = 1_000)

    private fun holding(bytes: ByteArray) =
        FileExporter { _, out -> FileOutputStream(out.fileDescriptor).write(bytes) }

    private fun store(bytes: ByteArray, compress: () -> Boolean) =
        KeptStore(dir, compress) { HeldDrive("d", holding(bytes)) }

    private fun onDisk() = dir.walk().filter { it.isFile }.sumOf { it.length() }

    private fun KeptStore.read() = open("d", file.id, file.size, file.changedMs)!!.use { it.readBytes() }

    @Test
    fun aCompressedCopyTakesLessRoomAndOpensTheSameWithTheSwitchOffAgain() = runBlocking {
        val bytes = ByteArray(100_000) { 'a'.code.toByte() }
        var on = true
        val store = store(bytes) { on }
        store.keep("d", file)

        assertTrue("${onDisk()} bytes on disk", onDisk() < bytes.size / 2)
        on = false
        assertTrue(store.has("d", file))
        assertArrayEquals(bytes, store.read())
        // kept again with the switch off: one plain copy, no leftover
        store.keep("d", file)
        assertEquals(bytes.size.toLong(), onDisk())
        on = true
        assertArrayEquals(bytes, store.read())
        store.drop("d", file)
        assertFalse(store.has("d", file))
    }

    @Test
    fun aFileThatDoesNotShrinkIsKeptAsItIs() = runBlocking {
        val bytes = ByteArray(100_000).also { Random(1).nextBytes(it) }
        val store = store(bytes) { true }
        store.keep("d", file)

        assertEquals(bytes.size.toLong(), onDisk())
        assertArrayEquals(bytes, store.read())
    }

    @Test
    fun nothingIsKeptFromADriveOtherThanTheFiles() {
        val store = KeptStore(dir) { HeldDrive("other", writer) }
        val file = Entry(1, "a.txt", null, false, 1, LocalDate.of(2026, 12, 29), false, changedMs = 1_000)

        assertThrows(IOException::class.java) { runBlocking { store.keep("d", file) } }

        assertFalse(store.has("d", file))
    }
}
