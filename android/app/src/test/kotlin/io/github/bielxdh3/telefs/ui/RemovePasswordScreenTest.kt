package io.github.bielxdh3.telefs.ui

import androidx.activity.ComponentActivity
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isDialog
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTextInput
import io.github.bielxdh3.telefs.AppLock
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.FakeRepository
import io.github.bielxdh3.telefs.Removable
import io.github.bielxdh3.telefs.Tab
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "en-rUS-w360dp-h640dp")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class RemovePasswordScreenTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    private val repository = Removable()
    private val model = AppModel(repository)

    private fun settings(drive: Int = 2) {
        model.qrScanned()
        model.openDrive(drive)
        if (drive == 2) model.unlockDrive(FakeRepository.DRIVE_PASSWORD)
        var state by mutableStateOf(model.state)
        model.onChange = { state = it }
        rule.setContent { TeleFsTheme(false) { App(model, state, AppLock(false, { false }, { 0 }) {}) { _, _ -> {} } } }
        rule.runOnUiThread { model.select(Tab.Settings) }
    }

    private fun inDialog(text: String) = rule.onNode(hasText(text) and hasAnyAncestor(isDialog()))

    private fun field() = rule.onNode(hasSetTextAction() and hasText("Current password"))

    private fun open() = rule.onNodeWithText("Remove password").performScrollTo().performClick()

    private fun confirm() {
        open()
        field().performTextInput("segredo")
        inDialog("Remove password").performScrollTo().performClick()
    }

    @Test
    fun theConfirmationSaysWhatRemovingDoesBeforeAnythingIsSent() {
        settings()
        open()

        inDialog(
            "Whoever can read the drive’s channel will be able to read all its files, old and new. " +
                "Nothing is uploaded again.",
        ).assertExists()
        inDialog("A password cannot be set on this drive again.").assertExists()
        inDialog("Remove password").assertIsNotEnabled()
        field().performTextInput("segredo")
        inDialog("Remove password").assertIsEnabled()
        assertEquals(emptyList<String>(), repository.removals)
    }

    @Test
    fun keepingThePasswordSendsNothingAndClearsWhatWasTyped() {
        settings()
        open()
        field().performTextInput("segredo")
        inDialog("Keep password").performScrollTo().performClick()

        assertEquals(emptyList<String>(), repository.removals)
        open()
        inDialog("Remove password").assertIsNotEnabled()
    }

    @Test
    fun onceRemovedNothingAboutAPasswordIsOffered() {
        settings()
        confirm()

        rule.onNodeWithText("Password removed.").assertExists()
        for (gone in listOf("Remove password", "Change drive password", "Add a password", "Password recovery")) {
            rule.onNodeWithText(gone).assertDoesNotExist()
        }
    }

    @Test
    fun aRefusalSaysWhatToDo() {
        settings()
        repository.fails = "bad_password"
        confirm()

        rule.onNodeWithText("Wrong current password. Type it again.").assertExists()
        rule.onNodeWithText("Remove password").assertExists()
    }

    @Test
    fun aDriveWithNoPasswordOffersNoRemoval() {
        settings(drive = 1)

        rule.onNodeWithText("Remove password").assertDoesNotExist()
    }
}
