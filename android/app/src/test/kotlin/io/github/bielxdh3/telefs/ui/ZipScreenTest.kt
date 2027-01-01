package io.github.bielxdh3.telefs.ui

import androidx.activity.ComponentActivity
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.AppState
import io.github.bielxdh3.telefs.ZipDrive
import io.github.bielxdh3.telefs.ZipNote
import io.github.bielxdh3.telefs.ZipWork
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import uniffi.telefs_android_bridge.Cancellation
import uniffi.telefs_android_bridge.NoHandle

private class QuietCancellation : Cancellation(NoHandle) {
    override fun cancel() = Unit

    override fun close() = Unit
}

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "en-rUS-w360dp-h640dp")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class ZipScreenTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    private val drive = ZipDrive().apply {
        add(1, "Trip", folder = true)
        add(3, "b.txt")
    }
    // A real one needs the bridge's cleaner, which Robolectric does not give.
    private val model = AppModel(repository = drive, newCancellation = { QuietCancellation() })

    private fun show(content: @Composable (AppState) -> Unit) {
        model.qrScanned()
        model.openDrive(1)
        var state by mutableStateOf(model.state)
        model.onChange = { state = it }
        rule.setContent { TeleFsTheme(false) { content(state) } }
    }

    @Test
    fun aSelectionCanBeMadeIntoAZipInTheDrive() {
        show { FilesScreen(model, it) }
        model.toggleSelect(3)

        rule.onNodeWithContentDescription("ZIP").performClick()
        rule.onNodeWithText("Make a ZIP").performClick()
        rule.waitForIdle()

        assertEquals(setOf("b.zip"), drive.made.keys)
    }

    @Test
    fun aFolderCanBeDownloadedAsAZip() {
        var offered = ""
        model.onSaveZip = { offered = it }
        show { FilesScreen(model, it) }
        model.open(1)

        rule.onNodeWithContentDescription("ZIP").performClick()
        rule.onNodeWithText("Download as ZIP").performClick()
        rule.waitForIdle()

        assertEquals("Trip.zip", offered)
    }

    @Test
    fun aPhoneFolderIsSentFileByFileUnlessZipIsChosen() {
        val chosen = mutableListOf<String>()
        rule.setContent {
            TeleFsTheme(false) { SendFolderDialog({ chosen += "files" }, { chosen += "zip" }, {}) }
        }

        rule.onNodeWithText("File by file").performClick()
        rule.onNodeWithText("As one ZIP").performClick()

        assertEquals(listOf("files", "zip"), chosen)
    }

    @Test
    fun theBarShowsTheZipBeingMadeAndWhyOneFailed() {
        var state by mutableStateOf(AppState(zip = ZipWork("Trip.zip", 50, 100)))
        rule.setContent { TeleFsTheme(false) { ZipBar(model, state) } }
        rule.onNodeWithText("Making Trip.zip · 50%").assertExists()
        rule.onNodeWithText("Cancel").assertExists()

        state = AppState(zipNote = ZipNote("Trip/a.txt"))
        rule.onNodeWithText("ZIP not made: Trip/a.txt changed or could not be read.").assertExists()

        state = AppState(zipNote = ZipNote(missing = 5L * 1024 * 1024))
        rule.onNodeWithText("Not enough space for the ZIP: 5.0 MB missing.").assertExists()
    }
}
