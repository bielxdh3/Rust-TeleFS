package io.github.bielxdh3.telefs.ui

import androidx.activity.ComponentActivity
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import io.github.bielxdh3.telefs.AppLock
import io.github.bielxdh3.telefs.Drive
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.AppState
import io.github.bielxdh3.telefs.Entry
import io.github.bielxdh3.telefs.Screen
import java.time.LocalDate
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** A drive that only reads offers no way to send: the tap would do nothing. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "en-rUS-w360dp-h640dp")
class ReadOnlyDriveTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    private fun show(readOnly: Boolean) {
        val file = Entry(5, "a.jpg", null, false, 10, LocalDate.of(2026, 1, 2), false)
        val state = AppState(screen = Screen.Main, entries = listOf(file), readOnly = readOnly)
        rule.setContent { TeleFsTheme(false) { FilesScreen(AppModel(), state) } }
    }

    private fun showFolder(readOnly: Boolean) {
        val folder = Entry(5, "Docs", null, true, 0, LocalDate.of(2026, 1, 2), false)
        val state = AppState(screen = Screen.Main, entries = listOf(folder), folderId = 5, readOnly = readOnly)
        rule.setContent { TeleFsTheme(false) { FilesScreen(AppModel(), state) } }
    }

    private fun showFile(readOnly: Boolean) {
        val file = Entry(5, "a.jpg", null, false, 10, LocalDate.of(2026, 1, 2), false)
        val state = AppState(screen = Screen.Main, entries = listOf(file), fileId = 5, readOnly = readOnly)
        rule.setContent { TeleFsTheme(false) { FileScreen(AppModel(), state) } }
    }

    private fun assertOffered(offered: Boolean, vararg labels: String) {
        for (label in labels) {
            rule.onAllNodesWithContentDescription(label).assertCountEquals(if (offered) 1 else 0)
        }
    }

    @Test
    fun aReadOnlyFolderOffersNoChange() {
        showFolder(readOnly = true)

        assertOffered(false, "New folder", "Rename folder", "Move", "Delete folder")
    }

    @Test
    fun aWritableFolderOffersThem() {
        showFolder(readOnly = false)

        assertOffered(true, "New folder", "Rename folder", "Move", "Delete folder")
    }

    @Test
    fun aReadOnlyFileOffersNoChange() {
        showFile(readOnly = true)

        assertOffered(false, "Rename", "Move", "Delete file")
    }

    @Test
    fun aWritableFileOffersThem() {
        showFile(readOnly = false)

        assertOffered(true, "Rename", "Move", "Delete file")
    }

    private fun showSettings(readOnly: Boolean) {
        val state = AppState(screen = Screen.Main, drive = Drive(1, "PC"), readOnly = readOnly)
        val lock = AppLock(false, { false }, { 0 }) {}
        rule.setContent { TeleFsTheme(false) { SettingsScreen(AppModel(), state, "", {}, lock) { _, _ -> {} } } }
    }

    @Test
    fun aReadOnlyDriveOffersNoBackupFolder() {
        showSettings(readOnly = true)

        rule.onNodeWithText("Choose folder").assertDoesNotExist()
    }

    @Test
    fun aWritableDriveOffersOne() {
        showSettings(readOnly = false)

        rule.onNodeWithText("Choose folder").assertExists()
    }

    @Test
    fun aReadOnlyDriveHasNoUploadButton() {
        show(readOnly = true)

        rule.onNodeWithText("Upload").assertDoesNotExist()
    }

    @Test
    fun aWritableDriveHasIt() {
        show(readOnly = false)

        rule.onNodeWithText("Upload").assertExists()
    }
}
