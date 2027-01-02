package io.github.bielxdh3.telefs.ui

import androidx.activity.ComponentActivity
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.hasScrollToIndexAction
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollToIndex
import androidx.compose.ui.test.performTextInput
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.AppState
import io.github.bielxdh3.telefs.Tab
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "w360dp-h640dp")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class RestoreScreensTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    private val model = AppModel()

    private fun show(content: @Composable (AppState) -> Unit): StateRestorationTester {
        var state by mutableStateOf(model.state)
        model.onChange = { state = it }
        return StateRestorationTester(rule).also { it.setContent { TeleFsTheme(false) { content(state) } } }
    }

    private val list get() = rule.onNode(hasScrollToIndexAction())

    // One list served every folder, so the root opened as far down as Fotos had been scrolled.
    @Test
    fun eachFolderKeepsItsOwnScrollPosition() {
        model.qrScanned()
        model.openDrive(model.state.drives.first().id)
        model.select(Tab.Files)
        show { App(model, it) }
        rule.onNodeWithText("Fotos").performClick()
        list.performScrollToIndex(5)
        rule.onNodeWithContentDescription("IMG_1952.jpg").assertIsDisplayed()

        rule.runOnIdle { model.back() }
        rule.onNodeWithText("Fotos").assertIsDisplayed().performClick()

        rule.onNodeWithContentDescription("IMG_1952.jpg").assertIsDisplayed()
    }

    @Test
    fun theSignInCodeIsNotKeptInTheSavedState() {
        model.usePhone()
        model.sendCode("11987654321")
        val tester = show { SignInScreen(model, it) }
        val typed = hasText("123", substring = true)
        rule.onNode(hasSetTextAction()).performTextInput("123")
        rule.onNode(hasSetTextAction()).assert(typed)

        tester.emulateSavedInstanceStateRestore()

        rule.onNode(hasSetTextAction()).assert(!typed)
    }
}
