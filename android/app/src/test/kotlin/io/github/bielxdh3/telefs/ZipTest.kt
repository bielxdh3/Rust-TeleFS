package io.github.bielxdh3.telefs

import java.io.ByteArrayInputStream
import java.io.File
import java.io.IOException
import java.io.InputStream
import java.time.LocalDate
import java.util.zip.ZipFile
import kotlin.random.Random
import kotlinx.coroutines.CancellationException
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

private fun item(path: String, bytes: ByteArray) = ZipItem(path, bytes.size.toLong(), 0, { ByteArrayInputStream(bytes) })

/** Writes [zip] to a file and opens it as another program would, by its directory. */
private fun <T> opened(zip: InputStream, look: (ZipFile) -> T): T {
    val file = File.createTempFile("made", ".zip")
    return try {
        file.outputStream().use { zip.use { input -> input.copyTo(it) } }
        ZipFile(file).use(look)
    } finally {
        file.delete()
    }
}

private fun ZipFile.names() = entries().asSequence().map { it.name }.toList()

private fun ZipFile.bytes(name: String) = getInputStream(getEntry(name)).readBytes()

private fun folder(id: Int, name: String, parent: Int? = null) =
    Entry(id, name, parent, true, 0, LocalDate.of(2026, 12, 1), false)

private fun file(id: Int, name: String, parent: Int? = null) =
    Entry(id, name, parent, false, 1, LocalDate.of(2026, 12, 1), false)

private fun paths(entries: List<Entry>, vararg picked: Int) =
    driveZip(entries, picked.toSet()) { ByteArrayInputStream(byteArrayOf(0)) }.map { it.path }

class ZipTest {
    @Test
    fun whatGoesInComesOutWithItsNameAndFolders() {
        val text = "abc ".repeat(5_000).toByteArray()
        val photo = Random(1).nextBytes(3_000_000)
        val items = listOf(
            ZipItem("Férias/", 0, 0, null),
            item("Férias/anotações 日本.txt", text),
            item("Férias/praia.JPG", photo),
            ZipItem("Férias/vazia/", 0, 0, null),
        )

        opened(ZipStream(items)) { zip ->
            assertEquals(items.map { it.path }, zip.names())
            assertTrue(zip.getEntry("Férias/vazia/").isDirectory)
            assertArrayEquals(text, zip.bytes("Férias/anotações 日本.txt"))
            assertArrayEquals(photo, zip.bytes("Férias/praia.JPG"))
        }
    }

    @Test
    fun whatIsAlreadyCompressedIsNotCompressedAgain() {
        val zeros = ByteArray(100_000)

        opened(ZipStream(listOf(item("a.txt", zeros), item("b.mp4", zeros), item("c.zip", zeros), item("d.txt", zeros)))) {
            assertTrue(it.getEntry("a.txt").compressedSize < 1_000)
            assertTrue(it.getEntry("b.mp4").compressedSize >= zeros.size)
            assertTrue(it.getEntry("c.zip").compressedSize >= zeros.size)
            assertTrue(it.getEntry("d.txt").compressedSize < 1_000)
        }
    }

    @Test
    fun aFileIsOnlyOpenedWhenItsTurnComes() {
        var opens = 0
        val items = listOf("a", "b").map { name ->
            ZipItem(name, 3_000_000, 0) {
                opens++
                ByteArrayInputStream(Random(2).nextBytes(3_000_000))
            }
        }
        val zip = ZipStream(items)

        zip.read(ByteArray(1_000))

        assertEquals(1, opens)
    }

    @Test
    fun aFileShorterOrLongerThanItWasFailsTheZipWithItsName() {
        for (actual in listOf(9, 11)) {
            val changed = ZipItem("dir/changed.txt", 10, 0) { ByteArrayInputStream(ByteArray(actual)) }

            val failure = assertThrows(ZipFailed::class.java) { ZipStream(listOf(changed)).readBytes() }

            assertEquals("dir/changed.txt", failure.path)
        }
    }

    @Test
    fun aFileThatDoesNotReadFailsTheZipWithItsName() {
        val broken = ZipItem("dir/broken.txt", 10, 0) { throw IOException("gone") }

        val failure = assertThrows(ZipFailed::class.java) { ZipStream(listOf(broken)).readBytes() }

        assertEquals("dir/broken.txt", failure.path)
    }

    @Test
    fun theLastCheckRunsBeforeTheZipIsComplete() {
        val zip = ZipStream(listOf(item("a.txt", byteArrayOf(1))), verify = { throw ZipFailed("a.txt") })

        assertThrows(ZipFailed::class.java) { zip.readBytes() }
    }

    @Test
    fun aStoppedZipReadsNoFurther() {
        var alive = true
        val zip = ZipStream(listOf(item("a.bin", Random(3).nextBytes(4_000_000))), alive = { alive })
        zip.read(ByteArray(1_000))

        alive = false

        assertThrows(CancellationException::class.java) { zip.readBytes() }
    }

    @Test
    fun moreThanSixtyFiveThousandEntriesStillOpen() {
        val items = List(66_000) { ZipItem("f$it/", 0, 0, null) }

        opened(ZipStream(items)) { assertEquals(66_000, it.size()) }
    }

    @Test
    fun aFileOverFourGigabytesKeepsItsSize() {
        val size = (1L shl 32) + 100
        val huge = ZipItem("huge.raw", size, 0) {
            object : InputStream() {
                var left = size

                override fun read(): Int = throw UnsupportedOperationException()

                override fun read(b: ByteArray, off: Int, len: Int): Int {
                    if (left == 0L) return -1
                    val n = minOf(len.toLong(), left).toInt()
                    left -= n
                    return n
                }
            }
        }

        opened(ZipStream(listOf(huge))) { assertEquals(size, it.getEntry("huge.raw").size) }
    }

    @Test
    fun theEstimateIsNeverUnderTheZip() {
        val items = listOf(item("a.jpg", Random(4).nextBytes(500_000)), item("é".repeat(100), byteArrayOf()))
        val estimate = zipEstimate(items)

        val made = ZipStream(items).readBytes().size

        assertTrue("$made > $estimate", made <= estimate)
    }

    @Test
    fun aChosenFolderGoesWithAllInItAndOnlyOnce() {
        val entries = listOf(folder(1, "Trip"), file(2, "a.txt", 1), folder(3, "empty", 1), file(4, "b.txt"))

        // The file inside the chosen folder is chosen too, as from a search.
        assertEquals(listOf("Trip/", "Trip/empty/", "Trip/a.txt", "b.txt"), paths(entries, 1, 2, 4))
    }

    @Test
    fun namesThatDifferOnlyInCaseStayApart() {
        val entries = listOf(file(1, "a.txt"), folder(2, "x"), file(3, "A.TXT", 2), file(4, "X"))

        assertEquals(listOf("x/", "x/A.TXT", "a.txt", "X (2)"), paths(entries, 1, 2, 4))
        assertEquals(listOf("a.txt", "A (2).TXT"), paths(entries, 1, 3))
    }

    @Test
    fun whatIsInTheRecycleBinIsNeverIncluded() {
        val entries = listOf(
            folder(1, ".Trash"), file(2, "gone.txt", 1), folder(3, "old", 1), file(4, "older.txt", 3), file(5, "here.txt"),
        )

        assertEquals(listOf("here.txt"), paths(entries, 1, 2, 3, 4, 5))
    }
}
