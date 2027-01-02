package io.github.bielxdh3.telefs.ui

import androidx.activity.ComponentActivity
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextInput
import io.github.bielxdh3.telefs.AppLock
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.AppState
import io.github.bielxdh3.telefs.Tab
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.core.graphics.Insets
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import androidx.compose.ui.test.onRoot
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/** What a run on a real phone found. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "w360dp-h640dp")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class PhoneReportTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    private val model = AppModel()

    private fun show(content: @Composable (AppState) -> Unit) {
        var state by mutableStateOf(model.state)
        model.onChange = { state = it }
        rule.setContent { TeleFsTheme(false) { content(state) } }
    }

    private fun app(tab: Tab) {
        model.qrScanned()
        model.openDrive(model.state.drives.first().id)
        model.select(tab)
        show { App(model, it, AppLock(false, { false }, { 0 }) {}) { _, _ -> {} } }
    }

    // The list followed the item that was on top, hiding what moved above it.
    @Test
    fun anotherOrderStartsTheListFromTheTop() {
        app(Tab.Files)

        rule.runOnIdle { model.toggleSort() }

        rule.onNodeWithText("Documentos").assertIsDisplayed()
    }

    @Test
    fun aSearchShowsItsFirstResult() {
        app(Tab.Files)

        rule.runOnIdle { model.search("img") }

        rule.onNodeWithText("IMG_2041.jpg").assertIsDisplayed()
    }

    @Test
    fun aNewFolderIsInSight() {
        app(Tab.Files)

        rule.runOnIdle { model.createFolder("Zebra") }

        rule.onNodeWithText("Zebra").assertIsDisplayed()
    }

    @Test
    fun backFromAPhotoOfTheGalleryReturnsToTheGallery() {
        app(Tab.Gallery)
        rule.onNodeWithText("Photos").performClick()
        rule.onNodeWithContentDescription("IMG_2041.jpg").performClick()

        rule.runOnIdle { model.back() }

        rule.runOnIdle { assertEquals(Tab.Gallery, model.state.tab) }
        // The filter is still the one chosen.
        rule.onNodeWithText("Size: Medium").assertExists()
    }

    @Test
    fun theGalleryTitleStaysPutWhateverTheFilter() {
        app(Tab.Gallery)
        val title = { rule.onNode(hasText("Gallery") and androidx.compose.ui.test.isHeading()).getUnclippedBoundsInRoot().top }
        val before = title()

        rule.onNodeWithText("Albums").performClick()

        assertEquals(before, title())
    }

    @Test
    fun theSearchCanBeCleared() {
        app(Tab.Files)
        rule.runOnIdle { model.search("img") }

        rule.onNodeWithContentDescription("Clear search").performClick()

        rule.runOnIdle { assertEquals("", model.state.query) }
    }

    // Above the keyboard: right under the field, not at the foot of the screen.
    @Test
    fun theUnlockButtonSitsUnderThePasswordField() {
        model.qrScanned()
        model.openDrive(model.state.drives.first { it.encrypted }.id)
        show { SignInScreen(model, it) }

        val field = rule.onNode(hasSetTextAction()).getUnclippedBoundsInRoot()
        val button = rule.onNodeWithText("Unlock").getUnclippedBoundsInRoot()

        assertTrue("${button.top} after ${field.bottom}", (button.top - field.bottom).value < 64)
    }

    @Test
    fun todayIsNotCapitalisedInTheMiddleOfALine() {
        app(Tab.Files)
        rule.runOnIdle {
            model.openFile(model.state.entries.first { it.name == "IMG_2041.jpg" }.id)
            model.select(Tab.Home)
        }

        rule.onNodeWithText("Opened today").assertExists()
    }

    @Test
    fun theVersionShownNamesTheBuild() {
        app(Tab.Settings)
        val build = System.getenv("GITHUB_SHA")?.let { "-r ${it.take(7)}" }.orEmpty()

        rule.onNodeWithText("2.0.0-dev$build").assertExists()
    }

    // The folder's own bar stayed under the selection's: its trash deleted the whole folder.
    @Test
    fun aSelectionInAFolderHidesTheFoldersActions() {
        app(Tab.Files)
        val file = model.state.entries.first { !it.isFolder && it.parent != null }

        rule.runOnIdle {
            model.open(file.parent!!)
            model.toggleSelect(file.id)
        }

        rule.onNodeWithContentDescription("Delete folder").assertDoesNotExist()
        rule.onNodeWithContentDescription("Rename folder").assertDoesNotExist()
        rule.onAllNodesWithContentDescription("Move").assertCountEquals(1)
    }

    // Deleting several did not say that a folder takes what is inside with it.
    @Test
    fun deletingAChosenFolderSaysItsContentGoesToo() {
        app(Tab.Files)
        val folder = model.state.entries.first { f -> f.isFolder && f.parent == null && model.state.entries.any { it.parent == f.id } }
        val file = model.state.entries.first { !it.isFolder && it.parent == null }
        val warning = "Includes everything inside the folders."
        rule.runOnIdle { model.toggleSelect(file.id) }
        rule.onNodeWithContentDescription("Delete").performClick()
        rule.onNodeWithText(warning).assertDoesNotExist()
        rule.onNodeWithText("Cancel").performClick()

        rule.runOnIdle { model.toggleSelect(folder.id) }
        rule.onNodeWithContentDescription("Delete").performClick()

        rule.onNodeWithText(warning).assertIsDisplayed()
    }

    // The keyboard covered the main button: only the field being typed in was kept in sight.
    private fun typeWithTheKeyboardOpen() {
        rule.onNode(hasSetTextAction()).performClick()
        rule.runOnUiThread {
            val keyboard = WindowInsetsCompat.Builder()
                .setInsets(WindowInsetsCompat.Type.ime(), Insets.of(0, 0, 0, 300))
                .setVisible(WindowInsetsCompat.Type.ime(), true)
                .build()
            ViewCompat.dispatchApplyWindowInsets(rule.activity.window.decorView, keyboard)
        }
        rule.waitForIdle()
    }

    // Not assertIsDisplayed: it passes for the sliver of a button the phone showed.
    private fun assertWholeAboveTheKeyboard(label: String) {
        val bottom = rule.onNodeWithText(label).getUnclippedBoundsInRoot().bottom
        val top = rule.onRoot().getUnclippedBoundsInRoot().bottom - with(rule.density) { 300.toDp() }
        assertTrue("$label ends at $bottom, the keyboard starts at $top", bottom <= top)
    }

    @Test
    fun theKeyboardLeavesSendCodeInSight() {
        show { App(model, it, AppLock(false, { false }, { 0 }) {}) { _, _ -> {} } }

        typeWithTheKeyboardOpen()

        assertWholeAboveTheKeyboard("Send code")
    }

    @Test
    fun theKeyboardLeavesUnlockInSight() {
        model.qrScanned()
        model.openDrive(model.state.drives.first { it.encrypted }.id)
        show { App(model, it, AppLock(false, { false }, { 0 }) {}) { _, _ -> {} } }

        typeWithTheKeyboardOpen()

        assertWholeAboveTheKeyboard("Unlock")
    }
}
