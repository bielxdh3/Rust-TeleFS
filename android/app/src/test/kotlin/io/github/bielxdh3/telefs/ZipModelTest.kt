package io.github.bielxdh3.telefs

import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream
import java.io.IOException
import java.io.InputStream
import java.time.LocalDate
import java.util.zip.ZipInputStream
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import uniffi.telefs_android_bridge.Cancellation

internal fun zipNames(bytes: ByteArray) =
    ZipInputStream(ByteArrayInputStream(bytes)).use { zip -> generateSequence { zip.nextEntry?.name }.toList() }

/** A drive held in memory, which keeps only the files that were copied to the end. */
internal class ZipDrive(name: String = "Casa") : Repository {
    override val drives = listOf(Drive(1, name))
    val list = mutableListOf<Entry>()
    val made = mutableMapOf<String, ByteArray>()
    var read: (Entry) -> InputStream = { ByteArrayInputStream(ByteArray(it.size.toInt())) }

    override val entries get() = list.toList()

    fun add(id: Int, name: String, parent: Int? = null, folder: Boolean = false, size: Long = if (folder) 0 else 4) {
        list += Entry(id, name, parent, folder, size, LocalDate.of(2026, 12, 1), false)
    }

    override fun contents(file: Entry, cancel: Cancellation) = read(file)

    override fun destination() = Destination { parent, name, source ->
        made[name] = source.readBytes()
        list += Entry(100 + made.size, name, parent, false, made.getValue(name).size.toLong(), LocalDate.of(2026, 12, 1), false)
    }
}

private class ZipPhone : PhoneFolders {
    var files = listOf(PhoneFile("a.txt", 3, 1, "src:a"), PhoneFile("sub/.trashed-1-x.jpg", 3, 1, "src:t"))
    var folders = listOf("empty", "sub")
    var read: () -> Unit = {}
    val deleted = mutableListOf<String>()

    override fun files(tree: String) = files

    override fun everything(tree: String) = files to folders

    override fun delete(source: String) {
        deleted += source
    }

    override fun open(source: String): InputStream {
        read()
        return ByteArrayInputStream(ByteArray(3))
    }
}

class ZipModelTest {
    private val drive = ZipDrive().apply {
        add(1, "Trip", folder = true)
        add(2, "a.txt", 1)
        add(3, "b.txt")
    }
    private val phone = ZipPhone()
    private var room = Long.MAX_VALUE

    private val model by lazy {
        AppModel(repository = drive, phone = phone, room = { room }).apply {
            qrScanned()
            openDrive(1)
        }
    }

    private fun made() = drive.made.mapValues { zipNames(it.value) }

    @Test
    fun aDriveIsNotTakenOffWhileAZipIsMadeInIt() {
        val notes = mutableListOf<RemoveNote?>()
        drive.read = {
            model.removeDrive()
            notes += model.state.removeNote
            model.deleteDrive()
            notes += model.state.removeNote
            ByteArrayInputStream(ByteArray(it.size.toInt()))
        }
        model.makeZip(setOf(1))

        assertEquals(listOf(RemoveNote.Busy, RemoveNote.Busy), notes)
    }

    /** The note names a file of that drive. */
    @Test
    fun whyAZipWasNotMadeGoesWithItsDrive() {
        drive.read = { throw IOException("gone") }
        val model = AppModel(
            repository = object : Repository by drive {
                override fun removeDrive(id: Int, forget: (String) -> Unit) = Unit
            },
            phone = phone,
            room = { room },
        )
        model.qrScanned()
        model.openDrive(1)
        model.makeZip(setOf(1))
        assertEquals("Trip/a.txt", model.state.zipNote?.path)

        model.removeDrive()
        assertNull(model.state.zipNote)
    }

    @Test
    fun aFolderIsZippedBesideItself() {
        model.makeZip(setOf(1))

        assertEquals(mapOf("Trip.zip" to listOf("Trip/", "Trip/a.txt")), made())
        assertNull(model.state.entries.first { it.name == "Trip.zip" }.parent)
        assertNull(model.state.zip)
        assertNull(model.state.zipNote)
    }

    @Test
    fun aTakenZipNameGetsANumber() {
        drive.add(4, "trip.ZIP")

        model.makeZip(setOf(1))

        assertEquals(setOf("Trip (2).zip"), made().keys)
    }

    @Test
    fun severalChosenAreNamedAfterTheDriveAndNothingIsDeleted() {
        model.makeZip(setOf(1, 3))

        assertEquals(mapOf("Casa.zip" to listOf("Trip/", "Trip/a.txt", "b.txt")), made())
        assertEquals(listOf("Trip", "a.txt", "b.txt", "Casa.zip"), drive.list.map { it.name })
    }

    @Test
    fun aZipNamedAfterADriveGetsANameTheDriveTakes() {
        val named = ZipDrive("Casa: fotos?").apply {
            add(1, "a.txt")
            add(2, "b.txt")
        }
        AppModel(repository = named).apply {
            qrScanned()
            openDrive(1)
            makeZip(setOf(1, 2))
        }

        assertEquals(setOf("Casa_ fotos_.zip"), named.made.keys)
    }

    @Test
    fun aFileThatDoesNotReadLeavesNoZipAndIsNamed() {
        drive.read = { throw IOException("offline") }

        model.makeZip(setOf(1))

        assertEquals(emptyMap<String, List<String>>(), made())
        assertEquals(ZipNote("Trip/a.txt"), model.state.zipNote)
        assertNull(model.state.zip)
    }

    @Test
    fun aFileChangedWhileZippingLeavesNoZipAndIsNamed() {
        drive.read = {
            val old = drive.list[1]
            drive.list[1] = old.copy(changedMs = old.changedMs + 1)
            ByteArrayInputStream(ByteArray(4))
        }

        model.makeZip(setOf(1))

        assertEquals(emptyMap<String, List<String>>(), made())
        assertEquals(ZipNote("Trip/a.txt"), model.state.zipNote)
    }

    @Test
    fun aZipThatDoesNotFitSaysHowMuchIsMissingAndReadsNothing() {
        var reads = 0
        drive.read = { ByteArrayInputStream(ByteArray(4)).also { reads++ } }
        room = 10

        model.makeZip(setOf(1))

        val items = driveZip(drive.entries, setOf(1)) { ByteArrayInputStream(ByteArray(0)) }
        assertEquals(ZipNote(missing = zipEstimate(items) - 10), model.state.zipNote)
        assertEquals(0, reads)
        assertEquals(emptyMap<String, List<String>>(), made())
    }

    @Test
    fun aCancelledZipLeavesNothingAndSaysNothing() {
        var reads = 0
        drive.read = {
            reads++
            model.cancelZip()
            ByteArrayInputStream(ByteArray(4))
        }

        model.makeZip(setOf(1, 3))

        assertEquals(1, reads)
        assertEquals(emptyMap<String, List<String>>(), made())
        assertNull(model.state.zip)
        assertNull(model.state.zipNote)
    }

    @Test
    fun whileItIsMadeTheZipShowsItsName() {
        var shown: String? = null
        drive.read = {
            shown = model.state.zip?.name
            ByteArrayInputStream(ByteArray(4))
        }

        model.makeZip(setOf(3))

        assertEquals("b.zip", shown)
    }

    @Test
    fun aZipIsDownloadedToTheChosenPlaceAndListedWithTheDownloads() {
        var offered = ""
        model.onSaveZip = { offered = it }
        val out = ByteArrayOutputStream()

        model.askZipDownload(setOf(1))
        model.zipTo("content://saved/1") { write -> write(out) }

        assertEquals("Trip.zip", offered)
        assertEquals(listOf("Trip/", "Trip/a.txt"), zipNames(out.toByteArray()))
        val download = model.state.downloads.single()
        assertEquals("Trip.zip" to DownloadStatus.Done, download.name to download.status)
        assertEquals(emptyMap<String, List<String>>(), made())
    }

    @Test
    fun aZipDownloadThatFailsNamesTheFile() {
        drive.read = { throw IOException("offline") }

        model.askZipDownload(setOf(1))
        model.zipTo("content://saved/1") { write -> write(ByteArrayOutputStream()) }

        assertEquals(DownloadStatus.Failed, model.state.downloads.single().status)
        assertEquals(ZipNote("Trip/a.txt"), model.state.zipNote)
    }

    @Test
    fun aFolderOfThePhoneGoesAsOneZipWithItsEmptyFoldersAndStaysOnThePhone() {
        model.zipFolder("content://tree", "Trip")

        // "Trip" is taken by a folder of the drive, not by a ZIP.
        assertEquals(mapOf("Trip.zip" to listOf("Trip/", "Trip/empty/", "Trip/sub/", "Trip/a.txt")), made())
        assertEquals(emptyList<String>(), phone.deleted)
    }

    @Test
    fun aPhoneFileChangedWhileZippingLeavesNoZipAndIsNamed() {
        phone.read = { phone.files = listOf(PhoneFile("a.txt", 3, 2, "src:a")) }

        model.zipFolder("content://tree", "Trip")

        assertEquals(emptyMap<String, List<String>>(), made())
        assertEquals(ZipNote("Trip/a.txt"), model.state.zipNote)
    }
}
