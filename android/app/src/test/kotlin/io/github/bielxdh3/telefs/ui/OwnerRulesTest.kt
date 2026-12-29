package io.github.bielxdh3.telefs.ui

import androidx.activity.ComponentActivity
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsOff
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isToggleable
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.AppState
import io.github.bielxdh3.telefs.Entry
import io.github.bielxdh3.telefs.FakeRepository
import io.github.bielxdh3.telefs.KeptFiles
import io.github.bielxdh3.telefs.Repository
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** The owner's screen rules: no fixed explanations, and a warning only where the choice is made. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "en-rUS-w360dp-h640dp")
class OwnerRulesTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    private fun show(model: AppModel, content: @Composable (AppState) -> Unit) {
        var state by mutableStateOf(model.state)
        model.onChange = { state = it }
        rule.setContent { TeleFsTheme(false) { content(state) } }
    }

    private fun silent(value: String) {
        rule.waitForIdle()
        rule.onNodeWithText(value, substring = true).assertDoesNotExist()
    }

    /** A repository that does not call itself a demonstration, so the real screens show. */
    private class Real(private val data: FakeRepository = FakeRepository()) : Repository by data {
        override val demo = false
        override val openDrive = "drive"
        override fun opensAlone(drive: io.github.bielxdh3.telefs.Drive) = true
    }

    @Test
    fun theSignInStepsCarryNoFixedExplanations() {
        val model = AppModel(Real())
        show(model) { SignInScreen(model, it) }
        rule.runOnUiThread { model.usePhone() }
        silent("Use your Telegram number")
        silent("Your session stays on this phone")

        rule.runOnUiThread { model.sendCode("11987654321") }
        silent("the password comes next")

        rule.runOnUiThread { model.submitCode(FakeRepository.CODE) }
        silent("two-step verification")
    }

    @Test
    fun theDrivePasswordStepCarriesNoFixedExplanation() {
        val model = AppModel()
        model.qrScanned()
        model.openDrive(model.state.drives.first { it.encrypted }.id)
        show(model) { SignInScreen(model, it) }

        silent("This drive is encrypted")
    }

    private val held = mutableSetOf<Int>()

    private val store = object : KeptFiles {
        override fun has(drive: String, file: Entry) = file.id in held

        override suspend fun keep(drive: String, file: Entry) {
            held += file.id
        }

        override fun drop(drive: String, file: Entry) {
            held -= file.id
        }

        override fun clear() = held.clear()
    }

    private val warning = "The copy on this phone is not protected by the drive password."

    private val keep get() = rule.onNode(isToggleable() and hasText("Keep offline"))

    private fun fileOf(encrypted: Boolean) {
        val model = AppModel(Real(), kept = store)
        model.qrScanned()
        model.openDrive(model.state.drives.first { it.encrypted == encrypted }.id)
        model.openFile(5)
        show(model) { FileScreen(model, it) }
    }

    @Test
    fun keepingAnEncryptedFileWarnsOnlyWhenItIsSwitchedOn() {
        fileOf(encrypted = true)
        silent(warning)

        keep.performScrollTo().performClick()
        rule.onNodeWithText(warning).assertExists()
        assertEquals(emptySet<Int>(), held)

        rule.onNodeWithText("Cancel").performClick()
        silent(warning)
        keep.assertIsOff()

        keep.performScrollTo().performClick()
        rule.onNodeWithText("Turn on").performClick()
        silent(warning)
        assertEquals(setOf(5), held)

        // Letting it go asks nothing.
        keep.performScrollTo().performClick()
        silent(warning)
        assertEquals(emptySet<Int>(), held)
    }

    @Test
    fun keepingAFileOfAPlainDriveAsksNothing() {
        fileOf(encrypted = false)

        keep.performScrollTo().performClick()
        rule.waitForIdle()

        assertEquals(setOf(5), held)
    }
}
