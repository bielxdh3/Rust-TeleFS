package io.github.bielxdh3.telefs.ui

import androidx.activity.ComponentActivity
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.Download
import io.github.bielxdh3.telefs.Entry
import io.github.bielxdh3.telefs.FakeRepository
import io.github.bielxdh3.telefs.FileNote
import io.github.bielxdh3.telefs.KeptFiles
import io.github.bielxdh3.telefs.Repository
import java.io.IOException
import kotlinx.coroutines.CompletableDeferred
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** Folders kept offline. In the demonstration's drive, "Fotos" (1) lacks 10, 13 and more; "Documentos" (2) lacks 11. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "en-rUS-w360dp-h640dp")
class KeptFolderTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    /** A repository that does not call itself a demonstration, so the real screens show. */
    private class Real(private val data: FakeRepository = FakeRepository()) : Repository by data {
        override val demo = false
        override val openDrive = "drive"
        override fun opensAlone(drive: io.github.bielxdh3.telefs.Drive) = true
    }

    private val held = mutableSetOf<Int>()
    private val broken = mutableSetOf<Int>()
    private val dropped = mutableSetOf<Int>()
    private var gate: CompletableDeferred<Unit>? = null
    private var metered = false
    private var meteredAfterFirst = false

    private val store = object : KeptFiles {
        override fun has(drive: String, file: Entry) = file.id in held

        override suspend fun keep(drive: String, file: Entry) {
            dropped -= file.id
            gate?.await()
            // As the real store: dropping a file deletes what is being written of it.
            if (file.id in broken || file.id in dropped) throw IOException("not kept")
            held += file.id
            if (meteredAfterFirst) metered = true
        }

        override fun drop(drive: String, file: Entry) {
            held -= file.id
            dropped += file.id
        }

        override fun clear() = held.clear()
    }

    /** The drive as a PC leaves it, once [moved] is set. */
    private class Changing(private val real: Repository = Real()) : Repository by real {
        var moved = emptySet<Int>()
        override val entries
            get() = real.entries.map { if (it.id in moved) it.copy(parent = null) else it }
    }

    @Test
    fun aFileThePcMovesOutOfAKeptFolderLosesItsCopy() {
        val drive = Changing()
        val model = AppModel(drive, kept = store).apply {
            qrScanned()
            openDrive(state.drives.first().id)
        }
        model.keepOffline(13, true)
        model.keepFolderOffline(1, true)

        drive.moved = setOf(10, 13)
        model.refreshDrive()

        assertEquals(false, 10 in held)
        // Chosen by itself: its copy is not the folder's to remove.
        assertEquals(true, 13 in held)
        assertEquals(true, 22 in held)
        assertEquals(false, model.state.entries.first { it.id == 10 }.onPhone)
    }

    private val model by lazy {
        AppModel(Real(), kept = store, metered = { metered }).apply {
            qrScanned()
            openDrive(state.drives.first().id)
        }
    }

    @Test
    fun aFileThatAlwaysFailsDoesNotHoldBackTheOthers() {
        broken += 10
        model.keepFolderOffline(1, true)

        assertEquals(true, 13 in held)
        assertEquals(true, 22 in held)
    }

    @Test
    fun theFolderSaysWhenSomeOfItCouldNotBeKept() {
        broken += 10
        var state by mutableStateOf(model.state)
        model.onChange = { state = it }
        model.open(1)
        model.keepFolderOffline(1, true)
        rule.setContent { TeleFsTheme(false) { FilesScreen(model, state) } }

        rule.onNodeWithText("Some files could not be kept on the phone.").assertExists()
    }

    @Test
    fun lettingAFolderGoKeepsWhatWasChosenOneByOne() {
        model.keepOffline(10, true)
        model.keepFolderOffline(1, true)
        model.keepFolderOffline(1, false)

        assertEquals(setOf(10), held)
    }

    @Test
    fun aFileLetGoInsideAKeptFolderStaysOff() {
        model.keepFolderOffline(1, true)
        model.keepOffline(10, false)
        model.keepFolderOffline(2, true)

        assertEquals(false, 10 in held)
        assertEquals(true, 11 in held)
    }

    @Test
    fun switchingTheFolderOnAgainBringsBackWhatWasLetGo() {
        model.keepFolderOffline(1, true)
        model.keepOffline(10, false)
        model.keepFolderOffline(1, false)
        model.keepFolderOffline(1, true)

        assertEquals(true, 10 in held)
    }

    @Test
    fun theCopyingStopsWhenThePhoneMovesToMobileData() {
        meteredAfterFirst = true
        model.keepFolderOffline(1, true)

        assertEquals(setOf(10), held)
    }

    @Test
    fun aFolderSwitchedOnOverMobileDataIsStillCopied() {
        metered = true
        model.keepFolderOffline(1, true)

        assertEquals(true, 22 in held)
    }

    @Test
    fun aFileChosenOverMobileDataDoesNotBringTheKeptFoldersWithIt() {
        meteredAfterFirst = true
        model.keepFolderOffline(1, true)
        model.keepOffline(11, true)

        assertEquals(setOf(10, 11), held)
    }

    @Test
    fun aFolderChosenOverMobileDataDoesNotBringTheOtherKeptFolders() {
        meteredAfterFirst = true
        model.keepFolderOffline(1, true)
        model.keepFolderOffline(2, true)

        assertEquals(setOf(10, 11), held)
    }

    @Test
    fun switchingAFolderOffDuringACopyIsNotAFailure() {
        val more = CompletableDeferred<Unit>()
        gate = more
        model.keepFolderOffline(1, true)
        model.keepFolderOffline(2, true)
        model.keepFolderOffline(1, false)
        more.complete(Unit)

        assertNotEquals(FileNote.KeepFailed, model.state.handOutNote)
        assertEquals(setOf(11), held)
    }

    @Test
    fun aFileChosenWhileAnotherIsBeingCopiedIsCopiedAfterIt() {
        val more = CompletableDeferred<Unit>()
        gate = more
        model.keepOffline(10, true)
        model.keepOffline(13, true)
        more.complete(Unit)

        assertEquals(setOf(10, 13), held)
    }

    @Test
    fun aFileKeptByItselfIsCopiedAgainAfterItChangesOnTheDrive() {
        model.keepOffline(10, true)
        // Its copy is of an older version: it no longer counts.
        held -= 10

        model.refreshDrive()

        assertEquals(true, 10 in held)
    }

    @Test
    fun aFailedDownloadCanBeRemovedFromTheList() {
        val file = model.state.entries.first { !it.isFolder }
        model.saving(file.id, "content://saved/1") { throw IOException("no space") }
        var state by mutableStateOf(model.state)
        model.onChange = { state = it }
        rule.setContent { TeleFsTheme(false) { UploadsScreen(model, state) } }

        rule.onNodeWithContentDescription("Remove ${file.name} from the list").performScrollTo().performClick()
        rule.waitForIdle()

        assertEquals(emptyList<Download>(), model.state.downloads)
    }
}
