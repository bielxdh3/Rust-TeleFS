package io.github.bielxdh3.telefs

import io.github.bielxdh3.telefs.upload.OpenDriveExecutor
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import uniffi.telefs_android_bridge.AccountInfo
import uniffi.telefs_android_bridge.AndroidSecretStore
import uniffi.telefs_android_bridge.Cancellation
import uniffi.telefs_android_bridge.DriveRecord
import uniffi.telefs_android_bridge.Login
import uniffi.telefs_android_bridge.LoginState
import uniffi.telefs_android_bridge.NoHandle

private class RemovalLogin : Login(NoHandle) {
    override suspend fun check(cancel: Cancellation): LoginState = LoginState.LoggedIn

    override suspend fun account(cancel: Cancellation) = AccountInfo("Ana", "5511900000000")
}

private class RemovalSecrets : AndroidSecretStore {
    val entries = mutableMapOf<String, ByteArray>()

    override fun get(key: String) = entries[key]

    override fun put(key: String, value: ByteArray) {
        entries[key] = value
    }

    override fun remove(key: String) {
        entries.remove(key)
    }
}

private class RemovalSends(var all: List<SavedSend>) : SendStore {
    override fun load() = all

    override fun save(all: List<SavedSend>) {
        this.all = all
    }

    override fun open(source: String): Int = throw java.io.IOException("no file")
}

private class RemovalChoices(override var folders: List<BackupFolder>) : BackupStore {
    override fun sent(folder: BackupFolder, path: String): String? = null

    override fun mark(folder: BackupFolder, path: String, stamp: String) = Unit
}

private class RemovalCopies : KeptFiles {
    val cleared = mutableListOf<String>()

    override fun has(drive: String, file: Entry) = false

    override suspend fun keep(drive: String, file: Entry) = Unit

    override fun drop(drive: String, file: Entry) = Unit

    override fun clear() {
        cleared += "everything"
    }

    override fun clear(drive: String) {
        cleared += drive
    }
}

/** What goes from the phone, and what stays, when a drive is removed or deleted. */
class DriveRemovalTest {
    @get:Rule
    val dir = TemporaryFolder()

    private val registry = FakeRegistry(FakeDrive())
    private val secrets = RemovalSecrets()
    private val recovery = RemovalSecrets()
    private val copies = RemovalCopies()
    private val marks = MemoryMarks()
    private val sends = RemovalSends(emptyList())
    private val backups =
        RemovalChoices(listOf(BackupFolder("a", "tree-a", "A"), BackupFolder("b", "tree-b", "B")))
    private val keys by lazy { DriveKeys(dir.root) }

    /** Two real drives, "Alpha" open, each with something of its own kept on the phone. */
    private fun real(): AppModel {
        registry.records += DriveRecord("a", "Alpha", 1L, 2L, false)
        registry.records += DriveRecord("b", "Beta", 3L, 4L, false)
        for (id in listOf("a", "b")) {
            keys.save(id, byteArrayOf(1))
            secrets.put("password:$id", "segredo".toByteArray())
        }
        marks.stars = listOf("a/1", "b/1")
        marks.kept = listOf("a/2", "b/2")
        marks.folders = listOf("a/3", "b/3")
        val passwords = RememberedPasswords(secrets, { false }, {})
        val model = AppModel(
            repository = BridgeRepository(registry, keys, passwords, recoverySecrets = recovery),
            executor = OpenDriveExecutor(),
            login = RemovalLogin(),
            sends = sends,
            backups = backups,
            marks = marks,
            kept = copies,
        )
        model.start()
        model.openDrive(1)
        assertEquals(Screen.Main, model.state.screen)
        return model
    }

    private fun assertBothKept() {
        assertEquals(listOf("a", "b"), registry.records.map { it.id })
        assertTrue(keys.load("a") != null && secrets.get("password:a") != null)
        assertEquals(listOf("a/1", "b/1"), marks.stars)
        assertEquals(2, backups.folders.size)
        assertEquals(emptyList<String>(), copies.cleared)
    }

    private fun assertOnlyBetaKept() {
        assertEquals(listOf("b"), registry.records.map { it.id })
        assertEquals(null, keys.load("a"))
        assertEquals(null, secrets.get("password:a"))
        assertTrue(keys.load("b") != null && secrets.get("password:b") != null)
        assertEquals(listOf("b/1"), marks.stars)
        assertEquals(listOf("b/2"), marks.kept)
        assertEquals(listOf("b/3"), marks.folders)
        assertEquals(listOf("b"), backups.folders.map { it.drive })
        assertEquals(listOf("a"), copies.cleared)
    }

    /** The trusted phone's secret and the mark of a key nobody saw, as each drive has them. */
    @Test
    fun aDriveThatGoesTakesItsRecoverySecretsWithIt() {
        for (id in listOf("a", "b")) {
            recovery.put("recovery:$id", byteArrayOf(1))
            recovery.put("unseen:$id", byteArrayOf(1))
        }
        val model = real()
        model.removeDrive()
        assertEquals(setOf("recovery:b", "unseen:b"), recovery.entries.keys)

        model.openDrive(1)
        model.deleteDrive()
        assertEquals(emptySet<String>(), recovery.entries.keys)
    }

    @Test
    fun aDriveIsNotTakenOffWhileItsRecoveryIsBeingSetUp() {
        lateinit var model: AppModel
        val notes = mutableListOf<RemoveNote?>()
        model = AppModel(object : Repository by FakeRepository() {
            override val demo = true

            override fun newRecoveryKey(drive: Int, password: String): String {
                model.removeDrive()
                notes += model.state.removeNote
                model.deleteDrive()
                notes += model.state.removeNote
                return "KEY"
            }
        })
        model.qrScanned()
        model.openDrive(model.state.drives.first().id)
        val before = model.state.drives
        model.recovery.newKey(model.state.drive!!.id, FakeRepository.DRIVE_PASSWORD)

        assertEquals(listOf(RemoveNote.Busy, RemoveNote.Busy), notes)
        assertEquals(before, model.state.drives)
        assertEquals("KEY", model.recovery.key)
    }

    /** A drive is known by its place in the list, which the next one takes over. */
    @Test
    fun whatWasReadOfARemovedDrivesRecoveryIsForgotten() {
        val model = AppModel()
        model.qrScanned()
        model.openDrive(model.state.drives.first().id)
        val drive = model.state.drive!!.id
        model.recovery.read(drive)
        assertNotNull(model.recovery.of(drive))

        model.removeDrive()
        assertNull(model.recovery.of(drive))
    }

    @Test
    fun removingTakesOnlyThatDrivesDataFromThePhone() {
        sends.all = listOf(SavedSend("b", null, "b.mp4", 1, "uri-b", paused = true))
        val model = real()
        model.removeDrive()

        assertOnlyBetaKept()
        assertEquals(listOf("remove a"), registry.takenOff)
        assertEquals(listOf("b"), sends.all.map { it.drive })
        assertEquals(Screen.Drives, model.state.screen)
        // What is left is first in the list now, and opens as itself.
        assertEquals(listOf(1 to "Beta"), model.state.drives.map { it.id to it.name })
        model.openDrive(1)
        assertEquals("b", model.screenKey)
    }

    @Test
    fun removingIsRefusedWhileThePhoneHasWhatTelegramDoesNot() {
        val model = real()
        registry.refusal = "unsent"
        model.removeDrive()

        assertBothKept()
        assertEquals("Alpha", model.state.drive?.name)
        assertEquals(RemoveNote.Unsent, model.state.removeNote)
    }

    @Test
    fun removingIsRefusedWhileASendIsUnfinished() {
        sends.all = listOf(SavedSend("a", null, "a.mp4", 1, "uri-a", paused = true))
        val model = real()
        model.removeDrive()

        assertBothKept()
        assertEquals(emptyList<String>(), registry.takenOff)
        assertEquals(1, sends.all.size)
        assertEquals(RemoveNote.Unsent, model.state.removeNote)
    }

    @Test
    fun nothingGoesWhenTelegramCannotBeReached() {
        sends.all = listOf(SavedSend("a", null, "a.mp4", 1, "uri-a", paused = true))
        val model = real()
        registry.refusal = "network_transient"
        model.deleteDrive()

        assertBothKept()
        assertEquals(1, sends.all.size)
        assertEquals(RemoveNote.Unreachable, model.state.removeNote)
    }

    @Test
    fun aChannelAnotherDriveUsesIsSaidAndNothingGoes() {
        val model = real()
        registry.refusal = "in_use"
        model.deleteDrive()

        assertBothKept()
        assertEquals(RemoveNote.InUse, model.state.removeNote)
    }

    @Test
    fun aWaitAskedByTelegramIsSaidAndNothingGoes() {
        val model = real()
        registry.refusal = "flood_wait"
        model.deleteDrive()

        assertBothKept()
        assertEquals(RemoveNote.Wait, model.state.removeNote)
    }

    @Test
    fun aDriveSavedByANewerTeleFsIsSaidAndNothingGoes() {
        val model = real()
        registry.refusal = "unsupported_schema"
        model.deleteDrive()

        assertBothKept()
        assertEquals(RemoveNote.Newer, model.state.removeNote)
    }

    @Test
    fun deletingDropsItsUnfinishedSendsAndLeavesTheOtherDrive() {
        sends.all = listOf(
            SavedSend("a", null, "a.mp4", 1, "uri-a", paused = true),
            SavedSend("b", null, "b.mp4", 1, "uri-b", paused = true),
        )
        val model = real()
        model.deleteDrive()

        assertOnlyBetaKept()
        assertEquals(listOf("delete a"), registry.takenOff)
        assertEquals(listOf("b"), sends.all.map { it.drive })
        assertEquals(Screen.Drives, model.state.screen)
        assertEquals(listOf("Beta"), model.state.drives.map { it.name })
    }
}
