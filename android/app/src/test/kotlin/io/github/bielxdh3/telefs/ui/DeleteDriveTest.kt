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
import io.github.bielxdh3.telefs.FakeRepository
import io.github.bielxdh3.telefs.Repository
import io.github.bielxdh3.telefs.Screen
import io.github.bielxdh3.telefs.Tab
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import uniffi.telefs_android_bridge.BridgeException

/** A drive can be taken off the phone, or deleted from Telegram, from Settings. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "w360dp-h640dp")
class DeleteDriveTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    /** The first drive open, on its settings. */
    private fun show(repository: Repository = FakeRepository()): AppModel {
        val model = AppModel(repository)
        model.qrScanned()
        model.openDrive(model.state.drives.first().id)
        model.select(Tab.Settings)
        var state by mutableStateOf(model.state)
        model.onChange = { state = it }
        rule.setContent { TeleFsTheme(false) { App(model, state, AppLock(false, { false }, { 0 }) {}) { _, _ -> {} } } }
        return model
    }

    private fun row(text: String) = rule.onNodeWithText(text).performScrollTo()

    private fun confirm() = rule.onNode(hasText("Delete drive", substring = true) and hasClickAction())

    private fun pass(millis: Long) {
        rule.mainClock.advanceTimeBy(millis)
        rule.waitForIdle()
    }

    private fun type(name: String) {
        rule.onNode(hasSetTextAction()).performTextReplacement(name)
        pass(50)
    }

    /** Asks to delete, with the clock held so that the wait can be watched. */
    private fun askDelete() {
        val row = row("Delete from Telegram")
        rule.mainClock.autoAdvance = false
        row.performClick()
        // A dialog is a window of its own: one advance makes it, the next composes what is in it.
        pass(500)
        pass(100)
    }

    @Test
    fun theButtonWaitsThreeSecondsEvenWithTheRightName() {
        val model = show()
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
        val model = show()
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
        show(object : Repository by FakeRepository() {
            override val demo = true

            override fun driveShared(id: Int) = true
        })
        row("Delete from Telegram").performClick()
        rule.onNodeWithText("on every device", substring = true).assertExists()
    }

    @Test
    fun aDriveOfThisPhoneAloneDoesNotSpeakOfOtherDevices() {
        show()
        row("Delete from Telegram").performClick()
        rule.onNodeWithText("There is no undo", substring = true).assertExists()
        rule.onNodeWithText("on every device", substring = true).assertDoesNotExist()
    }

    @Test
    fun removingAPhoneThatHoldsHalfOfTheRecoverySaysItIsDestroyed() {
        show(object : Repository by FakeRepository() {
            override val demo = true

            override fun holdsRecoveryHalf(drive: Int) = true
        })
        row("Remove from this phone").performClick()
        rule.onNodeWithText("half of the password recovery", substring = true).assertExists()
    }

    @Test
    fun removingAPhoneWithoutAHalfSaysNothingOfRecovery() {
        show()
        row("Remove from this phone").performClick()
        rule.onNodeWithText("half of the password recovery", substring = true).assertDoesNotExist()
    }

    @Test
    fun removingFromThePhoneAsksFirst() {
        val model = show()
        row("Remove from this phone").performClick()
        assertEquals(2, model.state.drives.size)
        rule.onNodeWithText("Remove").performClick()
        assertEquals(Screen.Drives, model.state.screen)
        assertEquals(listOf("TeleFS - Trabalho"), model.state.drives.map { it.name })
    }

    @Test
    fun aRefusedRemovalSaysWhy() {
        val model = show(object : Repository by FakeRepository() {
            override val demo = true

            override fun removeDrive(id: Int, forget: (String) -> Unit): Unit =
                throw BridgeException.Failed("unsent", null)
        })
        row("Remove from this phone").performClick()
        rule.onNodeWithText("Remove").performClick()
        row("Some files have not reached Telegram yet. Nothing was removed.").assertExists()
        assertEquals("TeleFS", model.state.drive?.name)
    }
}
