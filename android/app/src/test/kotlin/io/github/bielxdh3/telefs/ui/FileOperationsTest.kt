package io.github.bielxdh3.telefs.ui

import android.os.Looper
import androidx.activity.ComponentActivity
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.isDialog
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextReplacement
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.AppState
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/** Creating folders, renaming and deleting on the phone. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "en-rUS-w360dp-h640dp")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class FileOperationsTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    private val model = AppModel()

    private fun show(content: @Composable (AppState) -> Unit) {
        model.qrScanned()
        model.openDrive(model.state.drives.first().id)
        var state by mutableStateOf(model.state)
        model.onChange = { state = it }
        rule.setContent { TeleFsTheme(false) { content(state) } }
    }

    /** A dialog is a window of its own: the looper has to run as well as the clock. */
    private fun step() = repeat(3) {
        shadowOf(Looper.getMainLooper()).idle()
        rule.mainClock.advanceTimeBy(1_000)
    }

    /** A focused text field keeps the screen busy for good: the clock is stepped by hand. */
    private fun type(value: String) {
        rule.mainClock.autoAdvance = false
        step()
        rule.onNode(hasSetTextAction() and hasAnyAncestor(isDialog())).performTextReplacement(value)
        step()
    }

    private fun names() = model.state.entries.map { it.name }

    @Test
    fun aFolderIsCreatedUnderAFreeName() {
        show { FilesScreen(model, it) }

        rule.onNodeWithContentDescription("New folder").performClick()
        type("Fotos")
        rule.onNodeWithText("Create").performClick()
        step()

        assertTrue(names().toString(), "Fotos (2)" in names())
    }

    @Test
    fun aFileIsRenamed() {
        show { FileScreen(model, it) }
        model.openFile(model.state.entries.first { it.name == "IMG_2041.jpg" }.id)

        rule.onNodeWithContentDescription("Rename").performClick()
        type("praia.jpg")
        rule.onNodeWithText("Save").performClick()
        step()

        assertTrue("praia.jpg" in names())
        assertFalse("IMG_2041.jpg" in names())
    }

    @Test
    fun aFileIsDeletedOnlyAfterAYes() {
        show { FileScreen(model, it) }
        model.openFile(model.state.entries.first { it.name == "IMG_2041.jpg" }.id)

        rule.onNodeWithContentDescription("Delete file").performClick()
        assertTrue("IMG_2041.jpg" in names())
        rule.onNodeWithText("Delete").performClick()
        rule.waitForIdle()

        assertFalse("IMG_2041.jpg" in names())
    }
}
