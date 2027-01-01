package io.github.bielxdh3.telefs

import io.github.bielxdh3.telefs.upload.FakeUploadExecutor
import java.time.LocalDate
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Test

/** Pairs that are one name to the drive (simple uppercase) and two to lowercase(). */
private val SAME = listOf(
    "\u03c2" to "\u03c3", // Greek final sigma, sigma
    "i" to "\u0131", // i, dotless i
    "\u03bc" to "\u00b5", // Greek mu, micro sign
)

private class NamesDrive : BackupDrive {
    override val entries = mutableListOf<Entry>()

    fun put(parent: Int?, name: String, folder: Boolean = false): Int {
        entries += Entry(entries.size + 1, name, parent, folder, 1, LocalDate.EPOCH, false)
        return entries.size
    }

    override fun createFolder(parent: Int?, name: String) {
        put(parent, name, folder = true)
    }

    override suspend fun add(parent: Int?, name: String, file: PhoneFile) {
        put(parent, name)
    }
}

class NameCaseTest {
    private val drive = NamesDrive()
    private val camera = BackupFolder("home", "content://camera", "Camera")

    private fun backUp(path: String) {
        val phone = PhoneFolders { listOf(PhoneFile(path, 10, 1, "content://camera/$path")) }
        runBlocking { Backup(phone, NoBackups).run(camera, drive, root = null) }
    }

    /** The drive keeps the sharp s and its capital apart, which lowercase() does not. */
    @Test
    fun aCapitalSharpSIsNotNumberedForASharpS() {
        assertEquals("\u1E9E", freeName("\u1E9E", setOf(nameKey("\u00df"))))
    }

    @Test
    fun backupNumbersAFileTheDriveTakesForOneItHas() {
        val folder = drive.put(null, "Camera", folder = true)
        for ((there, new) in SAME) {
            drive.put(folder, "$there.txt")
            backUp("$new.txt")
            assertEquals("$new (2).txt", drive.entries.last().name)
        }
    }

    @Test
    fun backupNumbersAFolderWhoseNameTheDriveTakesForAFile() {
        val folder = drive.put(null, "Camera", folder = true)
        for ((there, new) in SAME) {
            drive.put(folder, there)
            backUp("$new/a.jpg")
            assertEquals("$new (2)", drive.entries.last { it.isFolder }.name)
        }
    }

    @Test
    fun sendingNumbersAFileTheDriveTakesForAnotherOne() {
        val fake = FakeUploadExecutor {}
        val model = AppModel(executor = fake)
        model.qrScanned()
        model.openDrive(model.state.drives.first().id)
        for ((first, second) in SAME) model.addFiles { listOf(PickedFile(first, 1), PickedFile(second, 1)) }

        assertEquals(SAME.flatMap { (first, second) -> listOf(first, "$second (2)") }, model.state.uploads.map { it.name })
    }

    @Test
    fun aNewFolderIsNumberedWhenTheDriveTakesItsNameForAnotherOne() {
        val model = AppModel(executor = FakeUploadExecutor {})
        model.qrScanned()
        model.openDrive(model.state.drives.first().id)
        for ((first, second) in SAME) {
            model.createFolder(first)
            model.createFolder(second)
            assertEquals("$second (2)", model.state.entries.last().name)
        }
    }
}
