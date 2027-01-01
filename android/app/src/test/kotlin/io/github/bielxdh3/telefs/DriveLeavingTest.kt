package io.github.bielxdh3.telefs

import io.github.bielxdh3.telefs.upload.OpenDriveExecutor
import kotlin.coroutines.CoroutineContext
import kotlinx.coroutines.CoroutineDispatcher
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import uniffi.telefs_android_bridge.AccountInfo
import uniffi.telefs_android_bridge.Cancellation
import uniffi.telefs_android_bridge.DriveRecord
import uniffi.telefs_android_bridge.Login
import uniffi.telefs_android_bridge.LoginState
import uniffi.telefs_android_bridge.NoHandle

private class LeavingLogin : Login(NoHandle) {
    override suspend fun check(cancel: Cancellation): LoginState = LoginState.LoggedIn

    override suspend fun account(cancel: Cancellation) = AccountInfo("Ana", "5511900000000")
}

/** Runs what it is given at once, or, while [holding], when [release] is called. */
private class Later : CoroutineDispatcher() {
    private val tasks = ArrayDeque<Runnable>()
    var holding = false

    override fun isDispatchNeeded(context: CoroutineContext) = holding

    override fun dispatch(context: CoroutineContext, block: Runnable) {
        tasks.add(block)
    }

    fun release() {
        holding = false
        while (tasks.isNotEmpty()) tasks.removeFirst().run()
    }

    /** As on a phone, where a copy can run while Telegram is still answering the removal. */
    fun releaseNewestFirst() {
        holding = false
        while (tasks.isNotEmpty()) tasks.removeLast().run()
    }
}

private class LeavingCopies : KeptFiles {
    val kept = mutableListOf<String>()

    override fun has(drive: String, file: Entry) = false

    override suspend fun keep(drive: String, file: Entry) {
        kept += "$drive/${file.name}"
    }

    override fun drop(drive: String, file: Entry) = Unit

    override fun clear() = Unit
}

private class LeavingChoices(override var folders: List<BackupFolder>) : BackupStore {
    override fun sent(folder: BackupFolder, path: String): String? = null

    override fun mark(folder: BackupFolder, path: String, stamp: String) = Unit
}

/** Nothing is written on a drive that is leaving the phone, and no drive leaves while one is. */
class DriveLeavingTest {
    @get:Rule
    val dir = TemporaryFolder()

    private val drive = FakeDrive()
    private val registry = FakeRegistry(drive)
    private val copies = Later()
    private val kept = LeavingCopies()
    private val marks = MemoryMarks()
    private var listings = 0
    private val phone = PhoneFolders {
        listings++
        emptyList()
    }

    private fun model(): AppModel {
        if (registry.records.isEmpty()) {
            registry.records += DriveRecord("a", "Alpha", 1L, 2L, false)
            registry.records += DriveRecord("b", "Beta", 3L, 4L, false)
        }
        return AppModel(
            repository = BridgeRepository(registry, DriveKeys(dir.root)),
            executor = OpenDriveExecutor(),
            login = LeavingLogin(),
            copies = copies,
            backups = LeavingChoices(listOf(BackupFolder("a", "tree-a", "A"))),
            phone = phone,
            marks = marks,
            kept = kept,
        )
    }

    private fun open(): AppModel {
        val model = model()
        model.start()
        model.openDrive(1)
        assertEquals(Screen.Main, model.state.screen)
        return model
    }

    private fun picked(name: String) = listOf(
        PickedFile(name, 1).apply { content = { byteArrayOf(7).inputStream() } },
    )

    private fun names() = drive.listChildren(1uL, 0u, 500u).map { it.name }

    @Test
    fun aDriveIsNotRemovedWhileAFileIsStillBeingCopiedOntoIt() {
        val model = open()
        copies.holding = true
        model.addFiles { picked("a.txt") }
        model.removeDrive()

        assertEquals(RemoveNote.Busy, model.state.removeNote)
        assertFalse(model.state.removing)
        copies.release()
        assertEquals(emptyList<String>(), registry.takenOff)
        assertEquals(listOf("a.txt"), names())
    }

    @Test
    fun filesPickedWhileTheDriveIsBeingRemovedAreNotCopiedOntoIt() {
        val model = open()
        copies.holding = true
        model.removeDrive()
        model.addFiles { picked("a.txt") }
        // Refused there and then, and said: nothing is left waiting to be written.
        assertTrue(model.state.catalogError)
        copies.releaseNewestFirst()

        assertEquals(listOf("remove a"), registry.takenOff)
        assertEquals(emptyList<String>(), names())
    }

    @Test
    fun aFileSharedWhileTheDriveIsBeingDeletedIsNotCopiedOntoIt() {
        val model = open()
        copies.holding = true
        model.deleteDrive()
        model.receive { picked("shared.txt") }
        copies.releaseNewestFirst()

        assertEquals(Screen.Drives, model.state.screen)
        assertEquals(emptyList<String>(), names())
        // Not dropped either: it goes to the drive opened next.
        model.openDrive(1)
        assertEquals(listOf("shared.txt"), names())
    }

    @Test
    fun noBackupRunsWhileTheDriveIsBeingRemoved() {
        val model = open()
        val before = listings
        copies.holding = true
        model.removeDrive()
        model.backUp()
        copies.release()

        assertEquals(before, listings)
    }

    @Test
    fun noOfflineCopyStartsWhileTheDriveIsBeingDeleted() {
        drive.createFile(1uL, "a.txt")
        val model = open()
        val file = model.state.entries.single().id
        copies.holding = true
        model.deleteDrive()
        model.keepOffline(file, true)
        copies.release()

        assertEquals(emptyList<String>(), kept.kept)
    }

    @Test
    fun aRemovalTheAppDiedInIsFinishedBeforeTheDrivesAreListed() {
        marks.stars = listOf("a/1", "b/1")
        registry.records += DriveRecord("a", "Alpha", 1L, 2L, false)
        registry.records += DriveRecord("b", "Beta", 3L, 4L, false)
        registry.unfinished = listOf("a")
        val model = model()
        model.start()

        assertEquals(listOf(1 to "Beta"), model.state.drives.map { it.id to it.name })
        assertEquals(listOf("b/1"), marks.stars)
    }
}
