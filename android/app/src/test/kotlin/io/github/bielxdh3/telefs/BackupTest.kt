package io.github.bielxdh3.telefs

import java.io.IOException
import java.time.LocalDate
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Test

private class SavedDrive : BackupDrive {
    override val entries = mutableListOf<Entry>()
    var failing = false
    var confirmed = false

    /** What reading the channel brings in. */
    var onSync: () -> Unit = {}

    override fun upToDate(): Boolean {
        onSync()
        return confirmed
    }

    override fun createFolder(parent: Int?, name: String) {
        entry(parent, name, folder = true, size = 0)
    }

    override suspend fun add(parent: Int?, name: String, file: PhoneFile) {
        if (failing) throw IOException("full")
        entry(parent, name, folder = false, size = file.size)
    }

    private fun entry(parent: Int?, name: String, folder: Boolean, size: Long) {
        entries += Entry(entries.size + 1, name, parent, folder, size, LocalDate.EPOCH, false)
    }

    /** As the real drive deletes: the file keeps its number and goes under ".Trash". */
    fun bin(name: String) {
        entry(null, ".Trash", folder = true, size = 0)
        val into = entries.last().id
        entries.replaceAll { if (it.name == name) it.copy(parent = into) else it }
    }

    /** As archiving does: the file or folder keeps its number and goes under the marked ".Archive". */
    fun archive(name: String) {
        entry(null, ".Archive", folder = true, size = 0)
        val into = entries.last().id
        entry(into, ".telefs-archive", folder = true, size = 0)
        entries.replaceAll { if (it.name == name) it.copy(parent = into) else it }
    }

    fun paths(): List<String> = entries.filter { !it.isFolder }.map { path(it) }.sorted()

    private fun path(entry: Entry): String =
        entries.find { it.id == entry.parent }?.let { path(it) + "/" + entry.name } ?: entry.name
}

private class ChosenPhone : PhoneFolders {
    val files = mutableListOf<PhoneFile>()

    val deleted = mutableListOf<String>()

    var onDelete: () -> Unit = {}

    val content = mutableMapOf<String, String>()

    override fun delete(source: String) {
        deleted += source
        onDelete()
    }

    var reads = 0

    override fun open(source: String) = content.getValue(source).byteInputStream().also { reads++ }

    fun put(path: String, size: Long, modified: Long = 1) {
        content["content://camera/$path"] = "$path $size $modified"
        files.removeAll { it.path == path }
        files += PhoneFile(path, size, modified, "content://camera/$path")
    }

    override fun files(tree: String) = files.toList()
}

private class Ledger : BackupStore {
    override var folders = emptyList<BackupFolder>()
    private val sent = mutableMapOf<String, String>()

    override fun sent(folder: BackupFolder, path: String) = sent["${folder.drive}|${folder.tree}|$path"]

    override fun mark(folder: BackupFolder, path: String, stamp: String) {
        sent["${folder.drive}|${folder.tree}|$path"] = stamp
    }
}

class BackupTest {
    private val phone = ChosenPhone()
    private val drive = SavedDrive()
    private val record = Ledger()
    private val camera = BackupFolder("home", "content://camera", "Camera")

    private fun run() = runBlocking { Backup(phone, record).run(camera, drive) }

    @Test
    fun withNoRecordToKeepAFileIsNotReadForAProof() {
        phone.put("a.jpg", 10)

        assertEquals(1, runBlocking { Backup(phone, NoBackups).run(camera, drive) })
        assertEquals(0, phone.reads)
    }

    @Test
    fun aMoveFolderDeletesFromThePhoneOnlyWhatTheDriveHasConfirmed() {
        val moving = camera.copy(move = true)
        val move = { runBlocking { Backup(phone, record).run(moving, drive) } }
        phone.put("a.jpg", 10)

        move()
        assertEquals(emptyList<String>(), phone.deleted)
        move()
        assertEquals(emptyList<String>(), phone.deleted)

        drive.confirmed = true
        move()
        assertEquals(listOf("content://camera/a.jpg"), phone.deleted)
    }

    private fun move() = runBlocking { Backup(phone, record).run(camera.copy(move = true), drive) }

    @Test
    fun aFileWithOtherContentUnderTheSameSizeAndDateStaysOnThePhone() {
        phone.put("a.jpg", 10)
        move()
        phone.content["content://camera/a.jpg"] = "edited"
        drive.confirmed = true
        move()

        assertEquals(emptyList<String>(), phone.deleted)
    }

    @Test
    fun aFileChangedOnTheDriveStaysOnThePhone() {
        phone.put("a.jpg", 10)
        move()
        drive.entries.replaceAll { if (it.name == "a.jpg") it.copy(changedMs = 5) else it }
        drive.confirmed = true
        move()

        assertEquals(emptyList<String>(), phone.deleted)
    }

    @Test
    fun whatAnotherDeviceThrewAwayIsReadBeforeDeleting() {
        phone.put("a.jpg", 10)
        move()
        drive.confirmed = true
        drive.onSync = {
            drive.onSync = {}
            drive.bin("a.jpg")
        }
        move()

        assertEquals(emptyList<String>(), phone.deleted)
    }

    @Test
    fun theChannelIsAskedAboutEachDeletion() {
        phone.put("a.jpg", 10)
        phone.put("b.jpg", 10)
        move()
        drive.confirmed = true
        phone.onDelete = { drive.confirmed = false }
        move()

        assertEquals(listOf("content://camera/a.jpg"), phone.deleted)
    }

    @Test
    fun aMoveFolderKeepsOnThePhoneWhatWentToTheRecycleBin() {
        val moving = camera.copy(move = true)
        val move = { runBlocking { Backup(phone, record).run(moving, drive) } }
        phone.put("a.jpg", 10)
        move()

        drive.bin("a.jpg")
        drive.confirmed = true
        move()

        assertEquals(emptyList<String>(), phone.deleted)
    }

    @Test
    fun aFolderThatKeepsDeletesNothing() {
        phone.put("a.jpg", 10)
        drive.confirmed = true
        run()
        run()
        assertEquals(emptyList<String>(), phone.deleted)
    }

    @Test
    fun newFilesGoUnderBackupWithTheirFolders() {
        phone.put("a.jpg", 10)
        phone.put("trip/b.jpg", 20)

        assertEquals(2, run())

        assertEquals(listOf("Backup/Camera/a.jpg", "Backup/Camera/trip/b.jpg"), drive.paths())
    }

    @Test
    fun anUnchangedFileIsNotSentAgainAlsoAfterARestart() {
        phone.put("a.jpg", 10)
        run()

        assertEquals(0, run())
        assertEquals(listOf("Backup/Camera/a.jpg"), drive.paths())
    }

    @Test
    fun aChangedFileIsSentBesideTheEarlierOne() {
        phone.put("a.jpg", 10)
        run()
        phone.put("a.jpg", 10, modified = 2)

        run()

        assertEquals(listOf("Backup/Camera/a (2).jpg", "Backup/Camera/a.jpg"), drive.paths())
    }

    @Test
    fun deletingOnThePhoneDeletesNothingFromTheDrive() {
        phone.put("a.jpg", 10)
        run()
        phone.files.clear()

        assertEquals(0, run())
        assertEquals(listOf("Backup/Camera/a.jpg"), drive.paths())
    }

    @Test
    fun whatTheGalleryThrewAwayOrIsStillSavingIsNotSent() {
        phone.put("a.jpg", 10)
        phone.put(".trashed-1800000000-b.jpg", 20)
        phone.put("trip/.pending-1800000000-c.mp4", 30)

        assertEquals(1, run())
        assertEquals(listOf("Backup/Camera/a.jpg"), drive.paths())
    }

    @Test
    fun aFileOnlyTouchedIsNotSentAgain() {
        phone.put("a.jpg", 10)
        phone.content["content://camera/a.jpg"] = "photo"
        run()
        phone.put("a.jpg", 10, modified = 2)
        phone.content["content://camera/a.jpg"] = "photo"

        assertEquals(0, run())
        assertEquals(listOf("Backup/Camera/a.jpg"), drive.paths())
    }

    @Test
    fun aFileStillBeingWrittenWaitsForALaterRun() {
        phone.put("a.mp4", 10, modified = System.currentTimeMillis())

        assertEquals(0, run())
        assertEquals(emptyList<String>(), drive.paths())

        phone.put("a.mp4", 30, modified = System.currentTimeMillis() - 60_000)
        assertEquals(1, run())
    }

    @Test
    fun aFileThatDidNotGoIsTriedAgain() {
        phone.put("a.jpg", 10)
        drive.failing = true
        assertEquals(0, run())
        drive.failing = false

        assertEquals(1, run())
    }

    @Test
    fun whatTheDriveAlreadyHasIsNotSentTwiceWhenTheRecordIsLost() {
        phone.put("a.jpg", 10)
        run()

        assertEquals(0, runBlocking { Backup(phone, Ledger()).run(camera, drive) })
        assertEquals(listOf("Backup/Camera/a.jpg"), drive.paths())
    }

    @Test
    fun anArchivedFileIsNotSentAgainEvenWithTheRecordLost() {
        phone.put("a.jpg", 10)
        run()
        drive.archive("Backup")

        assertEquals(0, runBlocking { Backup(phone, Ledger()).run(camera, drive) })
        assertEquals(listOf(".Archive/Backup/Camera/a.jpg"), drive.paths())
    }

    @Test
    fun anArchivedFileIsNotProofForDeletingAnOriginalNeverSent() {
        phone.put("a.jpg", 10)
        run()
        drive.archive("Backup")
        drive.confirmed = true

        val lost = Ledger()
        repeat(2) { runBlocking { Backup(phone, lost).run(camera.copy(move = true), drive) } }

        assertEquals(emptyList<String>(), phone.deleted)
    }

    @Test
    fun aPhoneFolderNamedLikeTheArchiveDoesNotGoIntoIt() {
        drive.createFolder(null, "x")
        drive.archive("x")
        phone.put("a.jpg", 10)

        runBlocking { Backup(phone, NoBackups).run(camera.copy(name = ".Archive"), drive, root = null) }

        assertEquals(listOf(".Archive (2)/a.jpg"), drive.paths())
    }
}
