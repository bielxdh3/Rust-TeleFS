package io.github.bielxdh3.telefs.ui

import androidx.activity.ComponentActivity
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextInput
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.AppState
import io.github.bielxdh3.telefs.Screen
import io.github.bielxdh3.telefs.Tab
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/** What the screens of 2.0 Essencial have to offer. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "w360dp-h640dp")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class EssentialTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    private val model = AppModel()

    private fun show(content: @Composable (AppState) -> Unit) {
        var state by mutableStateOf(model.state)
        model.onChange = { state = it }
        rule.setContent { TeleFsTheme(false) { content(state) } }
    }

    // Telegram's e-mail codes have six digits: cut to five, they could never be typed.
    @Test
    fun aSixDigitSignInCodeIsSentWhole() {
        model.usePhone()
        model.sendCode("11987654321")
        show { SignInScreen(model, it) }

        rule.onNode(hasSetTextAction()).performTextInput("123456")
        rule.onNodeWithText("Sign in").performClick()

        assertEquals(Screen.Code, model.state.screen)
    }

    @Test
    fun aRealDriveCanBeRefreshedFromItsFiles() {
        model.qrScanned()
        model.openDrive(model.state.drives.first().id)
        model.select(Tab.Files)
        show { FilesScreen(model, it.copy(demo = false)) }

        rule.onNodeWithContentDescription("Refresh").assertExists()
    }

    @Test
    fun theCodeScreenOffersToSendItAgain() {
        model.usePhone()
        model.sendCode("11987654321")
        show { SignInScreen(model, it) }

        rule.onNodeWithText("Send the code again").assertExists()
    }

    @Test
    fun aFileCanBeMovedFromItsScreen() {
        model.qrScanned()
        model.openDrive(model.state.drives.first().id)
        model.select(Tab.Files)
        val file = model.state.entries.first { !it.isFolder && it.parent == null }
        model.openFile(file.id)
        show { FileScreen(model, it) }

        rule.onNodeWithContentDescription("Move").performClick()
        rule.onNodeWithText("Documentos").performClick()

        assertEquals(2, model.state.entries.single { it.id == file.id }.parent)
    }
}
}
