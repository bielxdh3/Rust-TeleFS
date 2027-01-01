package io.github.bielxdh3.telefs

import java.io.File
import java.util.zip.ZipEntry
import java.util.zip.ZipOutputStream
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** A ZIP is somebody else's file: what it says is not believed, and nothing is written over. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class UnzipTest {
    private val drive = TreeDrive()
    private val unzip = Unzipper()

    private fun extract(zip: File, chosen: Set<Int>? = null, room: Long = Long.MAX_VALUE, name: String = "notes.zip"): Unzipping {
        val extraction = unzip.start(name)
        runBlocking { unzip.run(extraction, { FileArchive(zip) }, drive, null, chosen) { room } }
        return unzip.state!!
    }

    @Test
    fun entriesGoIntoANewFolderNamedAfterTheArchive() {
        val zip = File.createTempFile("real", ".zip").apply { deleteOnExit() }
        ZipOutputStream(zip.outputStream()).use {
            for ((name, text) in listOf("a.txt" to "alpha".repeat(50_000), "deep/er/b.txt" to "beta", "empty/" to "")) {
                it.putNextEntry(ZipEntry(name))
                it.write(text.toByteArray())
            }
        }
        drive.put("Notes", null, true)
        val result = extract(zip)
        assertEquals(mapOf("notes (2)/a.txt" to "alpha".repeat(50_000), "notes (2)/deep/er/b.txt" to "beta"), drive.files())
        assertTrue("notes (2)/empty" in drive.folders())
        assertEquals("notes (2)", result.folder)
        assertEquals(listOf("a.txt", "deep/er/b.txt"), result.extracted)
        assertEquals(emptyList<String>(), result.left)
        assertEquals(null, result.refusal)
        assertEquals(result.total, result.done)
    }

    @Test
    fun namesThatLeaveTheFolderOrTheDriveRefusesAreNotExtracted() {
        val bad = listOf("../up", "/root", "\\root", "C:\\x", "d/../e", "./f", "CON", "lpt1.txt", "a?b", "dot./x", "end ", "x/".repeat(40) + "deep", "n".repeat(256))
        val result = extract(zipFile(*(bad.map { Raw(it) } + Raw("ok.txt")).toTypedArray()))
        assertEquals(mapOf("notes/ok.txt" to "ok.txt"), drive.files())
        assertEquals(listOf("notes"), drive.folders())
        assertEquals(bad, result.left)
    }

    @Test
    fun repeatedNamesAndAFileWhereAFolderIsNeededAreNumbered() {
        extract(zipFile(Raw("a.txt", "1"), Raw("A.TXT", "2"), Raw("b", "3"), Raw("b/c", "4"), Raw("B/d", "5"), Raw("e/f", "6"), Raw("e", "7")))
        assertEquals(
            mapOf(
                "notes/a.txt" to "1", "notes/A (2).TXT" to "2", "notes/b" to "3", "notes/b (2)/c" to "4",
                "notes/b (2)/d" to "5", "notes/e/f" to "6", "notes/e (2)" to "7",
            ),
            drive.files(),
        )
    }

    @Test
    fun whatComesOutIsCountedAndCheckedNotBelieved() {
        val more = Raw("more".toByteArray(), ByteArray(100_000), deflate = true, size = 3)
        val stored = Raw("stored".toByteArray(), ByteArray(100), size = 3)
        val less = Raw("less".toByteArray(), "abc".toByteArray(), deflate = true, size = 9)
        val broken = Raw("broken".toByteArray(), "abc".toByteArray(), crc = 1)
        val result = extract(zipFile(more, stored, less, broken, Raw("ok")))
        assertEquals(mapOf("notes/ok" to "ok"), drive.files())
        assertEquals(listOf("more", "stored", "less", "broken"), result.left)
    }

    @Test
    fun ofTwoEntriesWithOneNameTheFailedOneIsStillListed() {
        val broken = Raw("a".toByteArray(), "2".toByteArray(), crc = 1)
        val result = extract(zipFile(Raw("a", "1"), broken))
        assertEquals(listOf("a"), result.extracted)
        assertEquals(listOf("a"), result.left)
    }

    @Test
    fun aPasswordIsNotSupportedAndSaidSo() {
        val result = extract(zipFile(Raw("a"), Raw("secret", flags = 1)))
        assertEquals(Refusal.Password, result.refusal)
        assertEquals(emptyList<Entry>(), drive.entries)
    }

    @Test
    fun withoutRoomNothingIsWritten() {
        val result = extract(zipFile(Raw("a", "x".repeat(100))), room = 150)
        assertEquals(Refusal.NoSpace, result.refusal)
        assertEquals(emptyList<Entry>(), drive.entries)
        assertEquals(listOf("a"), result.left)
    }

    @Test
    fun aHugeTotalIsRefused() {
        val huge = Raw("a".toByteArray(), size = 20L shl 30)
        assertEquals(Refusal.TooBig, extract(zipFile(huge, wide = true)).refusal)
    }

    @Test
    fun zip64IsRead() {
        extract(zipFile(Raw("a.txt", "alpha"), Raw("b.txt", "beta", deflate = true), wide = true))
        assertEquals(mapOf("notes/a.txt" to "alpha", "notes/b.txt" to "beta"), drive.files())
    }

    @Test
    fun somethingBeforeTheArchiveIsSkipped() {
        val zip = zipFile(Raw("a", "alpha"))
        zip.writeBytes(ByteArray(5_000) + zip.readBytes())
        extract(zip)
        assertEquals(mapOf("notes/a" to "alpha"), drive.files())
    }

    @Test
    fun namesThatAreNotUtf8AreReadAsTheOldDosCodePage() {
        // "café.txt" with é as 0x82.
        val old = byteArrayOf('c'.code.toByte(), 'a'.code.toByte(), 'f'.code.toByte(), 0x82.toByte()) + ".txt".toByteArray()
        extract(zipFile(Raw(old, "x".toByteArray())))
        assertEquals(mapOf("notes/café.txt" to "x"), drive.files())
    }

    @Test
    fun aNameThatLiesAboutBeingUtf8FailsClearly() {
        val result = extract(zipFile(Raw(byteArrayOf(0x82.toByte()), flags = 0x800)))
        assertEquals(Refusal.Names, result.refusal)
    }

    @Test
    fun tooManyEntriesAreListedInPartAndNotExtracted() {
        val zip = zipFile(*Array(MAX_ZIP_ENTRIES + 1) { Raw("f$it", "") })
        val listing = FileArchive(zip).use(::listZip)
        assertEquals(MAX_ZIP_ENTRIES, listing.items.size)
        assertTrue(listing.more)
        assertEquals(Refusal.TooMany, extract(zip).refusal)
        assertEquals(emptyList<Entry>(), drive.entries)
    }

    @Test
    fun whatIsNotAZipSaysItCannotBeRead() {
        val junk = File.createTempFile("junk", ".zip").apply {
            deleteOnExit()
            writeText("not a zip at all, however long it is made to be")
        }
        assertEquals(Refusal.Damaged, extract(junk).refusal)
    }

    @Test
    fun onlyWhatIsMarkedComesOutAFolderWithWhatIsInIt() {
        val result = extract(zipFile(Raw("a"), Raw("d/", ""), Raw("d/b"), Raw("e"), Raw("f")), chosen = setOf(1, 3))
        assertEquals(mapOf("notes/d/b" to "d/b", "notes/e" to "e"), drive.files())
        assertEquals(listOf("d/b", "e"), result.extracted)
    }

    @Test
    fun cancelledItSaysWhatCameOutAndKeepsNoHalfFile() {
        drive.adding = { if (it == "b") unzip.stop() }
        val result = extract(zipFile(Raw("a"), Raw("b"), Raw("c")))
        assertEquals(mapOf("notes/a" to "a"), drive.files())
        assertEquals(listOf("a"), result.extracted)
        assertEquals(listOf("b", "c"), result.left)
        assertTrue(result.ended)
        assertFalse(unzip.running)
    }

    @Test
    fun oneClosedStaysStoppedWhenAnotherStarts() {
        drive.adding = {
            if (it == "b") {
                unzip.close()
                unzip.start("other.zip")
            }
        }
        val result = extract(zipFile(Raw("a"), Raw("b"), Raw("c")))
        assertEquals(mapOf("notes/a" to "a"), drive.files())
        assertEquals(Unzipping("other.zip"), result)
    }
}
