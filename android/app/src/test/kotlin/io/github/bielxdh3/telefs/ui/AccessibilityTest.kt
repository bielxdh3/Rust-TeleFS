package io.github.bielxdh3.telefs.ui

import androidx.activity.ComponentActivity
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertIsNotSelected
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.assertTextContains
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isSelectable
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import androidx.core.graphics.Insets
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import io.github.bielxdh3.telefs.AppLock
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.AppState
import io.github.bielxdh3.telefs.R
import io.github.bielxdh3.telefs.Screen
import io.github.bielxdh3.telefs.Tab
import io.github.bielxdh3.telefs.Upload
import io.github.bielxdh3.telefs.UploadStatus
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/** What TalkBack is told and how the screens reflow, drawn on the JVM. */
@RunWith(RobolectricTestRunner::class)
// SDK 35: Robolectric needs Java 21 for 36, and the build runs on 17.
@Config(sdk = [35], qualifiers = "w360dp-h640dp")
// Real text measurement, so that line breaks are the ones a phone would make.
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class AccessibilityTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    private val model = AppModel()

    private fun show(content: @Composable (AppState) -> Unit) {
        var state by mutableStateOf(model.state)
        model.onChange = { state = it }
        rule.setContent { TeleFsTheme(false) { content(state) } }
    }

    private fun signIn() {
        model.qrScanned()
        model.openDrive(model.state.drives.first().id)
    }

    private fun text(id: Int, vararg args: Any) = rule.activity.getString(id, *args)

    private fun SemanticsNodeInteraction.layout(): TextLayoutResult {
        val results = mutableListOf<TextLayoutResult>()
        fetchSemanticsNode().config[SemanticsActions.GetTextLayoutResult].action!!(results)
        return results.single()
    }

    private val field get() = rule.onNode(hasSetTextAction())

    // A description on a field replaces what was typed in what TalkBack reads.
    private val noDescription = SemanticsMatcher.keyNotDefined(SemanticsProperties.ContentDescription)

    private fun error(id: Int) = SemanticsMatcher.expectValue(SemanticsProperties.Error, text(id))

    private fun tabWeight(label: Int) = rule
        .onNode(hasText(text(label)) and hasAnyAncestor(isSelectable()), useUnmergedTree = true)
        .layout().layoutInput.style.fontWeight

    @Test
    fun theSelectedTabIsBoldSoItDoesNotRestOnColour() {
        signIn()
        model.select(Tab.Files)
        show { App(model, it, AppLock(false, { false }, { 0 }) {}) { _, _ -> {} } }
        assertEquals(FontWeight.Bold, tabWeight(R.string.tab_files))
        assertNotEquals(FontWeight.Bold, tabWeight(R.string.tab_uploads))

        model.select(Tab.Uploads)
        assertEquals(FontWeight.Bold, tabWeight(R.string.tab_uploads))
        assertNotEquals(FontWeight.Bold, tabWeight(R.string.tab_files))
    }

    @Test
    fun thePhoneFieldIsReadWithItsLabelPrefixValueAndError() {
        model.usePhone()
        show { SignInScreen(model, it) }
        rule.onNode(hasText(text(R.string.send_code))).performClick()
        field.assert(error(R.string.error_phone_empty))

        field.performTextInput("11987")
        field.assert(noDescription)
            .assert(SemanticsMatcher.keyNotDefined(SemanticsProperties.Error))
            .assertTextContains(text(R.string.phone_label))
            .assertTextContains("+55 ")
            .assertTextContains("11987")
    }

    @Test
    fun theCodeFieldIsReadWithItsLabelValueAndError() {
        model.usePhone()
        model.sendCode("11987654321")
        show { SignInScreen(model, it) }
        field.performTextInput("000")
        field.assert(noDescription)
            .assertTextContains(text(R.string.code_label))
            .assertTextContains("000")

        rule.onNode(hasText(text(R.string.sign_in))).performClick()
        field.assert(error(R.string.error_code))
    }

    @Test
    fun theActiveCodeBoxIsThickerNotOnlyAnotherColour() {
        model.usePhone()
        model.sendCode("11987654321")
        show { SignInScreen(model, it) }
        fun height() = field.getUnclippedBoundsInRoot().let { it.bottom - it.top }
        val idle = height()
        field.performClick()
        rule.waitForIdle()
        // The line under the box being typed into grows from 2 to 4 dp, and the field with it.
        assertEquals(2f, (height() - idle).value, 0.5f)
    }

    @Test
    fun theCountryMenuSaysWhichCountryIsChosen() {
        model.usePhone()
        show { SignInScreen(model, it) }
        val brazil = "${text(R.string.country_br)} +55"
        val portugal = "${text(R.string.country_pt)} +351"
        fun open(name: Int, code: String) = rule.onNode(hasText(text(R.string.country, text(name), code))).performClick()

        open(R.string.country_br, "+55")
        rule.onNode(hasText(brazil)).assertIsSelected()
        rule.onNode(hasText(portugal)).assertIsNotSelected().performClick()

        open(R.string.country_pt, "+351")
        rule.onNode(hasText(portugal)).assertIsSelected()
        rule.onNode(hasText(brazil)).assertIsNotSelected()
    }

    @Test
    fun theSortButtonSaysTheOrderOnceAndWhatATapDoes() {
        signIn()
        show { FilesScreen(model, it) }
        val newest = text(R.string.sorted_by, text(R.string.sort_newest))
        val button = rule.onNode(hasContentDescription(newest))
        val config = button.fetchSemanticsNode().config
        // The visible word is inside the description already.
        assertFalse(SemanticsProperties.Text in config)
        assertEquals(text(R.string.change_order), config[SemanticsActions.OnClick].label)

        button.performClick()
        rule.onNode(hasContentDescription(text(R.string.sorted_by, text(R.string.sort_name)))).assertExists()
    }

    @Test
    fun whileTypingASearchTheFooterAndTheTabsGiveTheirSpaceToTheResults() {
        signIn()
        model.select(Tab.Files)
        show { App(model, it, AppLock(false, { false }, { 0 }) {}) { _, _ -> {} } }
        val upload = hasText(text(R.string.upload))
        val tabs = hasText(text(R.string.tab_settings))
        rule.onNode(upload).assertExists()
        rule.onNode(tabs).assertExists()

        field.performClick()
        rule.runOnUiThread {
            val keyboard = WindowInsetsCompat.Builder()
                .setInsets(WindowInsetsCompat.Type.ime(), Insets.of(0, 0, 0, 300))
                .setVisible(WindowInsetsCompat.Type.ime(), true)
                .build()
            ViewCompat.dispatchApplyWindowInsets(rule.activity.window.decorView, keyboard)
        }

        rule.onNode(upload).assertDoesNotExist()
        rule.onNode(tabs).assertDoesNotExist()
        field.assertExists()
    }

    @Test
    @Config(qualifiers = "pt-rBR-w320dp-h640dp")
    fun uploadButtonsKeepTheirWordsWholeAtTwiceTheFontSize() {
        val upload = Upload(1, "VID_1.mp4", null, 310L shl 20, 100L shl 20, UploadStatus.Paused, 5)
        show { _ ->
            CompositionLocalProvider(LocalDensity provides Density(LocalDensity.current.density, 2f)) {
                UploadsScreen(model, AppState(screen = Screen.Main, uploads = listOf(upload)))
            }
        }
        for (label in listOf(R.string.resume, R.string.cancel)) {
            val layout = rule.onNode(hasText(text(label)), useUnmergedTree = true).layout()
            assertEquals(text(label), 1, layout.lineCount)
        }
    }
}
