package io.github.bielxdh3.telefs.ui

import androidx.activity.ComponentActivity
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTextReplacement
import io.github.bielxdh3.telefs.AppLock
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.BackupFolder
import io.github.bielxdh3.telefs.BackupStore
import io.github.bielxdh3.telefs.BridgeRepository
import io.github.bielxdh3.telefs.DriveKeys
import io.github.bielxdh3.telefs.Entry
import io.github.bielxdh3.telefs.FakeDrive
import io.github.bielxdh3.telefs.FakeRegistry
import io.github.bielxdh3.telefs.FakeRepository
import io.github.bielxdh3.telefs.KeptFiles
import io.github.bielxdh3.telefs.MemoryMarks
import io.github.bielxdh3.telefs.RememberedPasswords
import io.github.bielxdh3.telefs.Repository
import io.github.bielxdh3.telefs.SavedSend
import io.github.bielxdh3.telefs.Screen
import io.github.bielxdh3.telefs.SendStore
import io.github.bielxdh3.telefs.Tab
import io.github.bielxdh3.telefs.upload.OpenDriveExecutor
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import uniffi.telefs_android_bridge.AccountInfo
import uniffi.telefs_android_bridge.AndroidSecretStore
import uniffi.telefs_android_bridge.Cancellation
import uniffi.telefs_android_bridge.DriveRecord
import uniffi.telefs_android_bridge.Login
import uniffi.telefs_android_bridge.LoginState
import uniffi.telefs_android_bridge.NoHandle

private class SignedIn : Login(NoHandle) {
    override suspend fun check(cancel: Cancellation): LoginState = LoginState.LoggedIn

    override suspend fun account(cancel: Cancellation) = AccountInfo("Ana", "5511900000000")
}

private class Secrets : AndroidSecretStore {
    val entries = mutableMapOf<String, ByteArray>()

    override fun get(key: String) = entries[key]

    override fun put(key: String, value: ByteArray) {
        entries[key] = value
    }

    override fun remove(key: String) {
        entries.remove(key)
    }
}

private class Sends(var all: List<SavedSend>) : SendStore {
    override fun load() = all

    override fun save(all: List<SavedSend>) {
        this.all = all
    }

    override fun open(source: String): Int = throw java.io.IOException("no file")
}

private class Picks(override var folders: List<BackupFolder>) : BackupStore {
    override fun sent(folder: BackupFolder, path: String): String? = null

    override fun mark(folder: BackupFolder, path: String, stamp: String) = Unit
}

private class Copies : KeptFiles {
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

/** A drive can be taken off the phone, or deleted from Telegram, from Settings. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "w360dp-h640dp")
class DeleteDriveTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    @get:Rule
    val dir = TemporaryFolder()

    private val registry = FakeRegistry(FakeDrive())
    private val secrets = Secrets()
    private val copies = Copies()
    private val marks = MemoryMarks()
    private val sends = Sends(emptyList())
    private val backups = Picks(listOf(BackupFolder("a", "tree-a", "A"), BackupFolder("b", "tree-b", "B")))
    private val keys by lazy { DriveKeys(dir.root) }

    private fun show(model: AppModel) {
        model.select(Tab.Settings)
        var state by mutableStateOf(model.state)
        model.onChange = { state = it }
        rule.setContent { TeleFsTheme(false) { App(model, state, AppLock(false, { false }, { 0 }) {}) { _, _ -> {} } } }
    }

    private fun demo(repository: Repository = FakeRepository()): AppModel {
        val model = AppModel(repository)
        model.qrScanned()
        model.openDrive(model.state.drives.first().id)
        show(model)
        return model
    }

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
            repository = BridgeRepository(registry, keys, passwords, kept = copies),
            executor = OpenDriveExecutor(),
            login = SignedIn(),
            sends = sends,
            backups = backups,
            marks = marks,
            kept = copies,
        )
        model.start()
        model.openDrive(1)
        assertEquals(Screen.Main, model.state.screen)
        show(model)
        return model
    }

    private fun tap(text: String) = rule.onNodeWithText(text).performClick()

    private fun confirm() = rule.onNode(hasText("Delete drive", substring = true) and hasClickAction())

    private fun pass(millis: Long) {
        rule.mainClock.advanceTimeBy(millis)
        rule.waitForIdle()
    }

    private fun type(name: String) {
        rule.onNode(hasSetTextAction()).performTextReplacement(name)
        pass(50)
    }

    private fun askDelete() {
        rule.onNodeWithText("Delete from Telegram").performScrollTo()
        rule.mainClock.autoAdvance = false
        tap("Delete from Telegram")
        pass(500)
    }

    private fun delete(name: String) {
        askDelete()
        type(name)
        pass(3_000)
        confirm().performClick()
        rule.mainClock.autoAdvance = true
        rule.waitForIdle()
    }

    private fun remove() {
        rule.onNodeWithText("Remove from this phone").performScrollTo().performClick()
        tap("Remove")
        rule.waitForIdle()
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

    @Test
    fun theButtonWaitsThreeSecondsEvenWithTheRightName() {
        val model = demo()
        askDelete()
        type("TeleFS")
        confirm().assertIsNotEnabled()
        pass(2_000)
        confirm().assertIsNotEnabled()
        pass(1_000)
        confirm().assertIsEnabled()
        assertEquals(2, model.state.drives.size)
    }

    @Test
    fun aWrongNameKeepsTheButtonShut() {
        val model = demo()
        askDelete()
        pass(3_000)
        for (wrong in listOf("", "telefs", "TeleF", "TeleFS - Trabalho")) {
            type(wrong)
            confirm().assertIsNotEnabled()
        }
        type("TeleFS")
        confirm().assertIsEnabled()
        confirm().performClick()
        pass(100)
        assertEquals(Screen.Drives, model.state.screen)
        assertEquals(listOf("TeleFS - Trabalho"), model.state.drives.map { it.name })
    }

    @Test
    fun aSyncedDriveWarnsThatEveryDeviceLosesIt() {
        demo(object : Repository by FakeRepository() {
            override val demo = true

            override fun driveShared(id: Int) = true
        })
        rule.onNodeWithText("Delete from Telegram").performScrollTo().performClick()
        rule.onNodeWithText("on every device", substring = true).assertExists()
    }

    @Test
    fun aDriveOfThisPhoneAloneDoesNotSpeakOfOtherDevices() {
        demo()
        rule.onNodeWithText("Delete from Telegram").performScrollTo().performClick()
        rule.onNodeWithText("There is no undo", substring = true).assertExists()
        rule.onNodeWithText("on every device", substring = true).assertDoesNotExist()
    }

    @Test
    fun removingTakesOnlyThatDrivesDataFromThePhone() {
        sends.all = listOf(SavedSend("b", null, "b.mp4", 1, "uri-b", paused = true))
        val model = real()
        remove()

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
        remove()

        assertBothKept()
        assertEquals("Alpha", model.state.drive?.name)
        rule.onNodeWithText("have not reached Telegram", substring = true).performScrollTo().assertExists()
    }

    @Test
    fun removingIsRefusedWhileASendIsUnfinished() {
        sends.all = listOf(SavedSend("a", null, "a.mp4", 1, "uri-a", paused = true))
        real()
        remove()

        assertBothKept()
        assertEquals(emptyList<String>(), registry.takenOff)
        assertEquals(1, sends.all.size)
        rule.onNodeWithText("have not reached Telegram", substring = true).performScrollTo().assertExists()
    }

    @Test
    fun nothingGoesWhenTelegramCannotBeReached() {
        sends.all = listOf(SavedSend("a", null, "a.mp4", 1, "uri-a", paused = true))
        real()
        registry.refusal = "network_transient"
        delete("Alpha")

        assertBothKept()
        assertEquals(1, sends.all.size)
        rule.onNodeWithText("Telegram could not be reached", substring = true).performScrollTo().assertExists()
    }

    @Test
    fun deletingDropsItsUnfinishedSendsAndLeavesTheOtherDrive() {
        sends.all = listOf(
            SavedSend("a", null, "a.mp4", 1, "uri-a", paused = true),
            SavedSend("b", null, "b.mp4", 1, "uri-b", paused = true),
        )
        val model = real()
        delete("Alpha")

        assertOnlyBetaKept()
        assertEquals(listOf("delete a"), registry.takenOff)
        assertEquals(listOf("b"), sends.all.map { it.drive })
        assertEquals(Screen.Drives, model.state.screen)
        assertFalse(model.state.drives.any { it.name == "Alpha" })
    }
}
