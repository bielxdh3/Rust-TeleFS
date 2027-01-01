package io.github.bielxdh3.telefs

import java.io.ByteArrayInputStream
import java.io.File
import java.io.InputStream
import java.io.OutputStream
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.Locale
import java.util.zip.CRC32
import java.util.zip.ZipFile
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

private fun zipped(path: String, text: String = path) =
    ZipItem(path, text.toByteArray().size.toLong(), 0, { ByteArrayInputStream(text.toByteArray()) })

private fun made(items: List<ZipItem>): File = File.createTempFile("made", ".zip").apply {
    deleteOnExit()
    outputStream().use { out -> ZipStream(items).use { it.copyTo(out) } }
}

/** Keeps only the end of what is written: an archive too large to hold. */
private class Tail : OutputStream() {
    private val kept = ByteArray(2 shl 20)
    var length = 0L
        private set

    override fun write(b: Int) = write(byteArrayOf(b.toByte()), 0, 1)

    override fun write(b: ByteArray, off: Int, len: Int) {
        for (i in 0 until len) kept[((length + i) % kept.size).toInt()] = b[off + i]
        length += len
    }

    fun archive() = object : Archive {
        override val size = length

        override fun read(offset: Long, length: Int): ByteArray {
            check(offset >= size - kept.size) { "no longer held: $offset" }
            return ByteArray(minOf(length.toLong(), size - offset).toInt()) { kept[((offset + it) % kept.size).toInt()] }
        }

        override fun close() = Unit
    }
}

/** What making and extracting ZIPs must do with each other, and with archives made to break them. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class ZipReviewTest {
    private val drive = TreeDrive()
    private val unzip = Unzipper()

    private fun extract(zip: File, chosen: Set<Int>? = null, name: String = "notes.zip"): Unzipping {
        val extraction = unzip.start(name)
        runBlocking { unzip.run(extraction, { FileArchive(zip) }, drive, null, chosen) { Long.MAX_VALUE } }
        return unzip.state!!
    }

    // The drive compares names by their capitals (crates/core/src/path.rs), not by their small letters.
    @Test
    fun namesTheDriveTakesAsOneAreNumberedNotLost() {
        val result = extract(zipFile(Raw("σ"), Raw("ς"), Raw("i"), Raw("ı"), Raw("µ/a"), Raw("μ/b")))

        assertEquals(emptyList<String>(), result.left)
        assertEquals(
            mapOf("notes/σ" to "σ", "notes/ς (2)" to "ς", "notes/i" to "i", "notes/ı (2)" to "ı", "notes/µ/a" to "µ/a", "notes/µ/b" to "μ/b"),
            drive.files(),
        )
    }

    @Test
    fun aZipNameTheDriveAlreadyHasInAnotherFormGetsANumber() {
        val named = ZipDrive().apply {
            add(1, "σ", folder = true)
            add(2, "ς.zip")
        }
        AppModel(repository = named, newCancellation = ::QuietCancellation).apply {
            qrScanned()
            openDrive(1)
            makeZip(setOf(1))
        }

        assertEquals(setOf("σ (2).zip"), named.made.keys)
    }

    @Test
    fun aNumberedNameStaysWithinWhatTheDriveTakes() {
        val long = "a".repeat(251)

        val result = extract(zipFile(Raw("$long.txt", "1"), Raw("${long.uppercase()}.TXT", "2")))

        assertEquals(emptyList<String>(), result.left)
        assertEquals(setOf("notes/$long.txt", "notes/${"A".repeat(247)} (2).TXT"), drive.files().keys)
    }

    @Test
    fun aShortenedNameIsNeverCutInsideACharacter() {
        val name = freeName("a" + "😀".repeat(127), setOf(nameKey("a" + "😀".repeat(127))))

        assertEquals("a" + "😀".repeat(125) + " (2)", name)
        // Here the limit falls inside a pair; with the "a" before it, it falls between two.
        assertEquals("😀".repeat(125) + " (2)", freeName("😀".repeat(127), setOf("😀".repeat(127))))
    }

    @Test
    fun aFolderWithTheLongestNameCanStillBeZipped() {
        val named = ZipDrive().apply { add(1, "n".repeat(255), folder = true) }
        AppModel(repository = named, newCancellation = ::QuietCancellation).apply {
            qrScanned()
            openDrive(1)
            makeZip(setOf(1))
        }

        assertEquals(setOf("n".repeat(251) + ".zip"), named.made.keys)
    }

    /** Android takes names that a computer, and so the drive, does not. */
    @Test
    fun aZipOfAPhoneFolderExtractsWhole() {
        val names = listOf("foto 10:30?.jpg", "nota.", "CON.txt", "fim ", "x".repeat(255), "X".repeat(255))
        val files = names.mapIndexed { i, name -> PhoneFile(name, 1, 1, "src:$i") }
        val items = phoneZip("aux", files, emptyList()) { ByteArrayInputStream(byteArrayOf(1)) }

        val result = extract(made(items))

        assertEquals(emptyList<String>(), result.left)
        assertEquals(names.size, drive.files().size)
        assertTrue(drive.files().keys.all { path -> path.split('/').all { it.length <= 255 } })
    }

    @Test
    fun aZipNamedAfterADeviceNameGetsANameTheDriveTakes() {
        assertEquals("_aux.zip", driveName("aux.zip"))
        assertEquals("_COM1", driveName("COM1"))
        assertEquals("console.zip", driveName("console.zip"))
    }

    @Test
    fun anArchiveAskingForTooManyFoldersWritesNothing() {
        // 400 files, each 31 folders deep in its own branch: 12,400 folders.
        val entries = List(400) { Raw("$it/" + "d/".repeat(30) + "f") }

        val result = extract(zipFile(*entries.toTypedArray()))

        assertEquals(Refusal.TooMany, result.refusal)
        assertEquals(emptyList<Entry>(), drive.entries)
    }

    /** The folder's files past what is listed would be missing, with nothing said. */
    @Test
    fun aFolderOfAPartlyListedArchiveIsNotExtractedAsIfItWereWhole() {
        val zip = zipFile(Raw("d/", ""), *Array(MAX_ZIP_ENTRIES) { Raw("d/f$it", "") })

        val result = extract(zip, chosen = setOf(0))

        assertEquals(Refusal.TooMany, result.refusal)
        assertEquals(emptyList<Entry>(), drive.entries)
    }

    /** Info-ZIP, WinZip and WinRAR keep the real name aside when the plain one cannot hold it. */
    @Test
    fun theUnicodeNameAsideIsUsedOnlyWhenItBelongsToTheName() {
        fun unicode(of: String, name: String): ByteArray {
            val text = name.toByteArray()
            val crc = CRC32().apply { update(of.toByteArray()) }.value
            return ByteBuffer.allocate(9 + text.size).order(ByteOrder.LITTLE_ENDIAN)
                .putShort(0x7075).putShort((5 + text.size).toShort()).put(1).putInt(crc.toInt()).put(text).array()
        }
        val kept = Raw("a?".toByteArray(), "1".toByteArray(), extra = unicode("a?", "aщ"))
        // Renamed by a program that did not know the field: the old name aside no longer counts.
        val stale = Raw("new".toByteArray(), "2".toByteArray(), extra = unicode("old", "old"))

        extract(zipFile(kept, stale))

        assertEquals(mapOf("notes/aщ" to "1", "notes/new" to "2"), drive.files())
    }

    /** Windows in Portuguese writes names in code page 850, where ã and õ are not what 437 has. */
    @Test
    fun namesFromAPortugueseWindowsAreReadOnAPortuguesePhone() {
        // "São João õ" as code page 850 has it.
        val name = byteArrayOf(0x53, 0xc6.toByte(), 0x6f, 0x20, 0x4a, 0x6f, 0xc6.toByte(), 0x6f, 0x20, 0xe4.toByte())
        val before = Locale.getDefault()
        try {
            Locale.setDefault(Locale.forLanguageTag("pt-BR"))

            extract(zipFile(Raw(name, "x".toByteArray())))
        } finally {
            Locale.setDefault(before)
        }

        assertEquals(mapOf("notes/São João õ" to "x"), drive.files())
    }

    // What follows held when it was tried.

    @Test
    fun whatIsMadeHereComesOutWholeWithNamesInSeveralScripts() {
        val names = listOf("empty", "one", "edge-1", "edge", "edge+1", "Ελληνικά.txt", "עברית", "中文 한글", "👨‍👩‍👧‍👦.txt", "é".repeat(255))
        val sizes = listOf(0, 1, 65_535, 65_536, 65_537)
        val texts = names.mapIndexed { i, name -> name to "z".repeat(sizes.getOrElse(i) { 3 }) }
        val items = listOf(ZipItem("top/", 0, 0, null), ZipItem("top/vazia/", 0, 0, null)) +
            texts.map { (name, text) -> zipped("top/$name", text) }

        val file = made(items)
        val result = extract(file)

        assertEquals(emptyList<String>(), result.left)
        assertEquals(texts.associate { (name, text) -> "notes/top/$name" to text }, drive.files())
        assertTrue("notes/top/vazia" in drive.folders())
        ZipFile(file).use { assertEquals(items.size, it.size()) }
    }

    @Test
    fun moreEntriesThanThirtyTwoBitsOfCountAreStillListed() {
        val listing = FileArchive(made(List(66_000) { ZipItem("f$it/", 0, 0, null) })).use(::listZip)

        assertTrue(listing.more)
        assertEquals(MAX_ZIP_ENTRIES, listing.items.size)
    }

    @Test
    fun whatIsPastFourGigabytesOfTheArchiveIsFoundAndRead() {
        val size = (1L shl 32) + 100
        // Stored, as a film is: the archive itself passes 4 GiB, and so does where the next one starts.
        val huge = ZipItem("huge.mp4", size, 0) {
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
        val tail = Tail()

        ZipStream(listOf(huge, zipped("after.txt", "after"))).use { it.copyTo(tail, 1 shl 20) }

        val archive = tail.archive()
        val items = listZip(archive).items
        assertEquals(listOf("huge.mp4" to size, "after.txt" to 5L), items.map { it.name to it.size })
        assertTrue(items[1].offset > 0xffffffffL)
        assertEquals("after", entryStream(archive, items[1]).use { it.readBytes().decodeToString() })
    }

    @Test
    fun oneEntryListedManyTimesOverTheSameBytesIsCountedEachTime() {
        val bytes = rawZip(listOf(Raw("a", "alpha")))
        val end = bytes.size - 22
        val index = ByteBuffer.wrap(bytes).order(ByteOrder.LITTLE_ENDIAN).getInt(end + 16)
        val record = bytes.copyOfRange(index, end)
        val tail = bytes.copyOfRange(end, bytes.size)
        ByteBuffer.wrap(tail).order(ByteOrder.LITTLE_ENDIAN).putInt(12, record.size * 3)
        val zip = File.createTempFile("overlap", ".zip").apply {
            deleteOnExit()
            writeBytes(bytes.copyOfRange(0, index) + record + record + record + tail)
        }

        extract(zip)

        assertEquals(mapOf("notes/a" to "alpha", "notes/a (2)" to "alpha", "notes/a (3)" to "alpha"), drive.files())
    }

    @Test
    fun signingOutWhileZippingLeavesNoZip() {
        val named = ZipDrive().apply { add(1, "a.txt") }
        val model = AppModel(repository = named, newCancellation = ::QuietCancellation).apply {
            qrScanned()
            openDrive(1)
        }
        named.read = {
            model.signOut()
            ByteArrayInputStream(ByteArray(4))
        }

        model.makeZip(setOf(1))

        assertEquals(emptyMap<String, ByteArray>(), named.made)
        assertNull(model.state.zip)
    }
}
