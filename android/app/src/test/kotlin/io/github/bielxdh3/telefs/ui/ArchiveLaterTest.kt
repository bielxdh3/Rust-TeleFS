package io.github.bielxdh3.telefs.ui

import androidx.activity.ComponentActivity
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsOn
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isToggleable
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import io.github.bielxdh3.telefs.ARCHIVE_FOLDER
import io.github.bielxdh3.telefs.ARCHIVE_MARK
import io.github.bielxdh3.telefs.AppLock
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.AppState
import io.github.bielxdh3.telefs.ArchiveView
import io.github.bielxdh3.telefs.Entry
import io.github.bielxdh3.telefs.FakeRepository
import io.github.bielxdh3.telefs.KeptFiles
import io.github.bielxdh3.telefs.Repository
import io.github.bielxdh3.telefs.Screen
import io.github.bielxdh3.telefs.Tab
import io.github.bielxdh3.telefs.archive
import java.time.LocalDate
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/** The archive beside what came later: folders kept offline and the folders whose versions are kept. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "en-rUS-w360dp-h640dp")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class ArchiveLaterTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    private fun folder(id: Int, name: String, parent: Int?) = Entry(id, name, parent, true, 0, LocalDate.EPOCH, false)

    private val archiveFolders = listOf(folder(900, ARCHIVE_FOLDER, null), folder(901, ARCHIVE_MARK, 900))

    /** A repository that does not call itself a demonstration, with the drive after a PC archived [gone]. */
    private inner class Real(private val data: FakeRepository = FakeRepository()) : Repository by data {
        var gone = emptySet<Int>()
        override val demo = false
        override val openDrive = "drive"
        override fun opensAlone(drive: io.github.bielxdh3.telefs.Drive) = true
        override val entries: List<Entry>
            get() = if (gone.isEmpty()) data.entries else {
                data.entries.map { if (it.id in gone) it.copy(parent = 900) else it } + archiveFolders
            }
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

    @Test
    fun aFileArchivedOutOfAKeptFolderLosesTheCopyTheFolderMade() {
        val drive = Real()
        val model = AppModel(drive, kept = store).apply {
            qrScanned()
            openDrive(state.drives.first().id)
        }
        model.keepOffline(13, true)
        model.keepFolderOffline(1, true)

        drive.gone = setOf(10, 13)
        model.refreshDrive()

        assertEquals(false, 10 in held)
        // Chosen by itself: its copy is not the folder's to remove.
        assertEquals(true, 13 in held)
        assertEquals(true, 22 in held)
        assertEquals(false, model.state.entries.first { it.id == 10 }.onPhone)
    }

    @Test
    fun anArchivedFolderCanStopBeingKeptOffline() {
        val state = AppState(
            screen = Screen.Main,
            entries = archiveFolders + folder(5, "Docs", 900),
            archive = ArchiveView(5),
            keptFolders = listOf(5),
        )
        rule.setContent { TeleFsTheme(false) { ArchivedScreen(AppModel(), state) } }

        rule.onNode(isToggleable() and hasText("Keep offline")).assertIsOn()
    }

    private val fake = FakeRepository()

    private fun versionSettings(): AppModel {
        val model = AppModel(fake)
        model.qrScanned()
        model.openDrive(1)
        var state by mutableStateOf(model.state)
        model.onChange = { state = it }
        rule.setContent { App(model, state, AppLock(false, { false }, { 0 }) {}) { _, _ -> {} } }
        rule.runOnUiThread { model.select(Tab.Settings) }
        rule.onNode(isToggleable() and hasText("Keep earlier versions")).performScrollTo().performClick()
        rule.onNodeWithText("Turn on").performClick()
        return model
    }

    private fun chooseFolders() = rule.onNodeWithText("Folders").performScrollTo().performClick()

    private fun offered(text: String, times: Int) =
        rule.onAllNodesWithText(text, substring = true).assertCountEquals(times)

    @Test
    fun theFoldersForVersionsAreNotTheArchivesOwn() {
        val model = versionSettings()
        rule.runOnUiThread { model.archive(setOf(3)) }

        chooseFolders()

        rule.onNode(isToggleable() and hasText("Fotos")).assertExists()
        offered(ARCHIVE_FOLDER, 0)
        offered("Projetos", 0)
    }

    @Test
    fun aChosenFolderThatWasArchivedCanStillBeLetGo() {
        val model = versionSettings()
        chooseFolders()
        rule.onNode(isToggleable() and hasText("Projetos")).performClick()
        rule.onNodeWithText("Done").performClick()
        rule.runOnUiThread { model.archive(setOf(3)) }

        chooseFolders()
        rule.onNode(isToggleable() and hasText("Archived/Projetos")).performClick()

        assertEquals(emptyList<Int>(), fake.versionRules().folders)
    }
}
