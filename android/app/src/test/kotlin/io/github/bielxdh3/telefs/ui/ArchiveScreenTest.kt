package io.github.bielxdh3.telefs.ui

import androidx.activity.ComponentActivity
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithText
import io.github.bielxdh3.telefs.ARCHIVE_FOLDER
import io.github.bielxdh3.telefs.ARCHIVE_MARK
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.AppState
import io.github.bielxdh3.telefs.ArchiveView
import io.github.bielxdh3.telefs.Entry
import io.github.bielxdh3.telefs.Screen
import java.time.LocalDate
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "en-rUS-w360dp-h640dp")
class ArchiveScreenTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    private fun entry(id: Int, name: String, parent: Int?, folder: Boolean = false) =
        Entry(id, name, parent, folder, 10, LocalDate.of(2026, 1, 2), false)

    private val entries = listOf(
        entry(1, ARCHIVE_FOLDER, null, folder = true),
        entry(2, ARCHIVE_MARK, 1, folder = true),
        entry(3, "old.pdf", 1),
        entry(4, "live.pdf", null),
    )

    private fun state(readOnly: Boolean = false) =
        AppState(screen = Screen.Main, entries = entries, archive = ArchiveView(), readOnly = readOnly)

    private fun offered(label: String, times: Int) =
        rule.onAllNodesWithContentDescription(label).assertCountEquals(times)

    @Test
    fun archivedShowsWhatIsThereAndNotTheMarker() {
        rule.setContent { TeleFsTheme(false) { ArchivedScreen(AppModel(), state()) } }

        rule.onNodeWithText("old.pdf").assertExists()
        rule.onNodeWithText("live.pdf").assertDoesNotExist()
        rule.onNodeWithText(ARCHIVE_MARK).assertDoesNotExist()
        offered("Put back", 1)
        offered("Delete file", 1)
    }

    @Test
    fun aReadOnlyDriveOffersNoChangeInArchived() {
        rule.setContent { TeleFsTheme(false) { ArchivedScreen(AppModel(), state(readOnly = true)) } }

        rule.onNodeWithText("old.pdf").assertExists()
        offered("Put back", 0)
        offered("Delete file", 0)
    }

    @Test
    fun anArchivedFileOpenedOffersToBePutBackAndNotRenamedOrMoved() {
        rule.setContent { TeleFsTheme(false) { FileScreen(AppModel(), state().copy(fileId = 3)) } }

        offered("Put back", 1)
        offered("Share", 1)
        offered("Rename", 0)
        offered("Move", 0)
        offered("Archive", 0)
    }

    @Test
    fun aFileInTheListOffersArchive() {
        rule.setContent { TeleFsTheme(false) { FileScreen(AppModel(), state().copy(fileId = 4, archive = null)) } }

        offered("Archive", 1)
    }

    @Test
    fun aSelectionOffersArchive() {
        val chosen = state().copy(archive = null, selected = setOf(4))
        rule.setContent { TeleFsTheme(false) { FilesScreen(AppModel(), chosen) } }

        offered("Archive", 1)
        rule.onAllNodesWithText(ARCHIVE_FOLDER).assertCountEquals(0)
    }
}
