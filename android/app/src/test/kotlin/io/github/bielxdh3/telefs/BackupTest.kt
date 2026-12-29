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

    override fun upToDate() = confirmed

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

    fun paths(): List<String> = entries.filter { !it.isFolder }.map { path(it) }.sorted()

    private fun path(entry: Entry): String =
        entries.find { it.id == entry.parent }?.let { path(it) + "/" + entry.name } ?: entry.name
}

private class ChosenPhone : PhoneFolders {
    val files = mutableListOf<PhoneFile>()

    val deleted = mutableListOf<String>()

    override fun delete(source: String) {
        deleted += source
    }

    fun put(path: String, size: Long, modified: Long = 1) {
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
}
