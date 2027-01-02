package io.github.bielxdh3.telefs.ui

import androidx.activity.ComponentActivity
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import io.github.bielxdh3.telefs.AppLock
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.AppState
import io.github.bielxdh3.telefs.FakeRepository
import io.github.bielxdh3.telefs.R
import io.github.bielxdh3.telefs.Tab
import io.github.bielxdh3.telefs.addUpload
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/** The rows and notices the approved mockup has. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "w360dp-h640dp")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class MockupTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    private val model = AppModel()

    private fun show(content: @Composable (AppState) -> Unit) {
        var state by mutableStateOf(model.state)
        model.onChange = { state = it }
        rule.setContent { TeleFsTheme(false) { content(state) } }
    }

    private fun app() = show { App(model, it, AppLock(false, { false }, { 0 }) {}) { _, _ -> {} } }

    private fun text(id: Int, vararg args: Any) = rule.activity.getString(id, *args)

    private fun signIn() {
        model.qrScanned()
        model.openDrive(model.state.drives.first().id)
    }

    @Test
    fun settingsShowTheAccountAndTheVersion() {
        signIn()
        model.select(Tab.Settings)
        app()
        val account = FakeRepository().account!!
        rule.onNodeWithText(account.name).assertExists()
        rule.onNodeWithText(account.phone).assertExists()
        rule.onNodeWithText("TeleFS 2.0").performScrollTo().assertExists()
    }

    @Test
    fun thePasswordStepShowsTheHint() {
        model.sendCode("11987654321")
        model.submitCode(FakeRepository.CODE)
        show { SignInScreen(model, it) }
        rule.onNodeWithText(text(R.string.password_hint, FakeRepository().passwordHint!!)).assertExists()
    }

    @Test
    fun aCancelledUploadOffersToSendItAgain() {
        signIn()
        model.addUpload()
        model.select(Tab.Uploads)
        model.askCancel(model.state.uploads.single().id)
        model.confirmCancel()
        app()
        rule.onNodeWithText(text(R.string.upload_cancelled)).assertExists()

        rule.onNodeWithText(text(R.string.send_again)).performClick()

        rule.onNodeWithText(text(R.string.upload_cancelled)).assertDoesNotExist()
    }
}
