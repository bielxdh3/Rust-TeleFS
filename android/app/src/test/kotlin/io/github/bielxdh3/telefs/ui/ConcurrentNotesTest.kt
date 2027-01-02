package io.github.bielxdh3.telefs.ui

import androidx.activity.ComponentActivity
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithText
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.AppState
import io.github.bielxdh3.telefs.DriveNotReady
import io.github.bielxdh3.telefs.FakeRepository
import io.github.bielxdh3.telefs.FileNote
import io.github.bielxdh3.telefs.R
import io.github.bielxdh3.telefs.Repository
import java.io.IOException
import kotlin.coroutines.CoroutineContext
import kotlinx.coroutines.CoroutineDispatcher
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import uniffi.telefs_android_bridge.FoundDrive

/** Two operations running at once must not erase what the other one had to say. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "en-rUS-w360dp-h640dp")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class ConcurrentNotesTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    /** Answers only when told to, in the order told. */
    private class Waiting : CoroutineDispatcher() {
        val tasks = ArrayDeque<Runnable>()

        override fun dispatch(context: CoroutineContext, block: Runnable) {
            tasks.add(block)
        }

        fun answerFirst() = tasks.removeFirst().run()

        fun answerLast() = tasks.removeLast().run()
    }

    private class Account(private val fake: FakeRepository = FakeRepository()) : Repository by fake {
        var searchFails = false

        override fun discover(): List<FoundDrive> {
            if (searchFails) throw IOException("no answer")
            return listOf(FoundDrive(3, "TeleFS - Casa", supported = true, added = false))
        }

        override fun adopt(channelId: Long) = throw DriveNotReady()
    }

    private val account = Account()
    private val copies = Waiting()
    private val model = AppModel(account, copies = copies)

    private fun show(content: @Composable (AppState) -> Unit) {
        var state by mutableStateOf(model.state)
        model.onChange = { state = it }
        rule.setContent { TeleFsTheme(false) { content(state) } }
    }

    private fun says(id: Int) = rule.onNodeWithText(rule.activity.getString(id)).assertExists()

    /** A search and an addition, both still out: the search first in line. */
    private fun searchAndAdd() {
        model.qrScanned()
        copies.answerFirst()
        model.discover()
        model.adopt(3)
    }

    @Test
    fun aSearchThatAnswersLaterKeepsTheNoteOfAFailedAddition() {
        searchAndAdd()

        copies.answerLast()
        copies.answerFirst()

        show { DrivesScreen(model, it) }
        says(R.string.drive_not_ready)
    }

    @Test
    fun aSearchThatFailsLaterDoesNotReplaceTheNoteOfAFailedAddition() {
        searchAndAdd()
        account.searchFails = true

        copies.answerLast()
        copies.answerFirst()

        show { DrivesScreen(model, it) }
        says(R.string.drive_not_ready)
        says(R.string.drive_search_failed)
        says(R.string.retry)
    }

    @Test
    fun anAdditionThatFailsLaterDoesNotReplaceTheFailedSearch() {
        searchAndAdd()
        account.searchFails = true

        copies.answerFirst()
        copies.answerFirst()

        show { DrivesScreen(model, it) }
        says(R.string.drive_not_ready)
        says(R.string.drive_search_failed)
        says(R.string.retry)
    }

    private fun openAFile() {
        model.qrScanned()
        copies.answerFirst()
        model.openDrive(1)
        model.openFile(5)
    }

    private fun failToShare() = model.sharing(model.state.file!!) { throw IOException("no space") }

    @Test
    fun aSaveThatFinishesLaterKeepsTheFailedShare() {
        openAFile()
        failToShare()
        model.saving(5) {}

        copies.answerFirst()
        copies.answerFirst()

        show { FileScreen(model, it) }
        says(R.string.note_share_failed)
        says(R.string.note_downloaded)
    }

    @Test
    fun aShareThatFailsLaterKeepsTheFailedSave() {
        openAFile()
        model.saving(5) { throw IOException("no space") }
        failToShare()

        copies.answerFirst()
        copies.answerFirst()

        show { FileScreen(model, it) }
        says(R.string.note_save_failed)
        says(R.string.note_share_failed)
    }

    @Test
    fun aSecondSaveThatWorksDoesNotHideThatTheFirstFailed() {
        openAFile()
        model.saving(5) { throw IOException("no space") }
        model.saving(5) {}

        copies.answerFirst()
        copies.answerFirst()

        assertEquals(FileNote.SaveFailed, model.state.fileNote)
    }
}
