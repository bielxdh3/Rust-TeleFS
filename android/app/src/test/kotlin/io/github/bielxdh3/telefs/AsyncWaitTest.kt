package io.github.bielxdh3.telefs

import io.github.bielxdh3.telefs.upload.FakeUploadExecutor
import java.io.File
import java.nio.file.Files
import java.time.LocalDate
import kotlin.coroutines.CoroutineContext
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.telefs_android_bridge.FoundDrive

/** Runs nothing until told to: a slow disk or provider. */
private class Waiting : CoroutineDispatcher() {
    private val tasks = ArrayDeque<Runnable>()

    override fun dispatch(context: CoroutineContext, block: Runnable) {
        tasks.add(block)
    }

    val waiting get() = tasks.isNotEmpty()

    fun answerAll() {
        while (tasks.isNotEmpty()) tasks.removeFirst().run()
    }

    /** The last one asked answers first. */
    fun answerLast() = tasks.removeLast().run()
}

/** What the model reads after waiting must be what was true when it was asked. */
class AsyncWaitTest {
    private val executor = FakeUploadExecutor {}
    // The app's thread: an answer reaches it only after what the disk already had queued.
    private val main = Waiting()
    private val io = Waiting()
    private val copies = Waiting()
    private val repository = FakeRepository()
    private val model =
        AppModel(repository, executor, scope = CoroutineScope(main), io = io, copies = copies)
    private val state get() = model.state

    private fun signIn() {
        model.qrScanned()
        model.openDrive(1)
        answer()
    }

    private fun answer() {
        do {
            copies.answerAll()
            io.answerAll()
            main.answerAll()
        } while (copies.waiting || io.waiting || main.waiting)
    }

    private fun otherDrive() {
        model.openDrive(2)
        model.unlockDrive(FakeRepository.DRIVE_PASSWORD)
    }

    private fun pick(name: String) = model.addFiles { listOf(PickedFile(name, 1_000)) }

    private fun queued() = executor.uploads().map { it.name }

    private fun deleteOpenFolder() {
        model.askDeleteFolder()
        model.deleteFolder()
    }

    @Test
    fun aDeletedFolderCancelsTheUploadsOfTheDriveItWasOn() {
        signIn()
        model.open(1)
        pick("a.mp4")
        answer()
        otherDrive()
        model.open(1)
        pick("b.mp4")
        answer()
        model.openDrive(1)
        model.open(1)

        deleteOpenFolder()
        otherDrive()
        answer()

        assertEquals(listOf("b.mp4"), queued())
    }

    @Test
    fun filesAreNotQueuedIntoAFolderDeletedWhileTheyWereRead() {
        signIn()
        model.open(1)
        pick("a.mp4")

        deleteOpenFolder()
        answer()

        assertTrue(queued().isEmpty())
    }

    @Test
    fun filesPickedBeforeSigningOutAreNotQueuedAfterSigningInAgain() {
        signIn()
        pick("a.mp4")

        model.signOut()
        model.qrScanned()
        model.openDrive(1)
        answer()

        assertTrue(queued().isEmpty())
    }

    @Test
    fun anUploadCancelledBeforeSigningOutIsNotOfferedAfterSigningInAgain() {
        signIn()
        pick("a.mp4")
        answer()
        model.askCancel(state.uploads.single().id)
        model.confirmCancel()

        model.signOut()
        model.qrScanned()
        model.openDrive(1)
        answer()

        assertNull(state.cancelled)
    }

    @Test
    fun aFinishedUploadIsNotListedInAFolderDeletedBeforeItWasSeen() {
        signIn()
        model.open(1)
        pick("a.mp4")
        answer()
        executor.step()

        deleteOpenFolder()
        answer()

        assertTrue(state.entries.none { it.name == "a.mp4" })
    }

    @Test
    fun aSavedFileDoesNotMarkTheSameNumberOnAnotherDrive() {
        signIn()
        model.openFile(5)
        model.saving(5) {}

        otherDrive()
        model.openFile(5)
        answer()

        assertFalse(state.entries.single { it.id == 5 }.onPhone)
        assertNull(state.fileNote)
    }

    // The list of drives and another drive's password are not that drive.
    @Test
    fun aSavedFileIsStillMarkedWhileAnotherDriveAsksForItsPassword() {
        signIn()
        model.openFile(5)
        model.saving(5) {}

        model.switchDrive()
        model.openDrive(2)
        answer()
        model.back()
        model.back()

        assertTrue(state.entries.single { it.id == 5 }.onPhone)
    }

    @Test
    fun aCopyMadeForSharingIsDroppedWhenTheDriveIsLeft() {
        var shared: File? = null
        model.onShareReady = { shared = it }
        signIn()
        model.openFile(4)
        val copy = File(Files.createTempDirectory("share").toFile(), "a").apply { writeText("x") }
        model.sharing(state.file!!) { copy }

        model.switchDrive()
        answer()

        assertNull(shared)
        assertFalse(copy.exists())
    }

    /** A copy that exists once it is asked for, then is no longer wanted before anyone could look at it. */
    private fun assertAbandonedCopyIsDropped(ask: () -> Unit, abandon: () -> Unit) {
        val copy = File(Files.createTempDirectory("share").toFile(), "a").apply { writeText("x") }
        var handed: File? = null
        model.onShareReady = { handed = it }
        model.onShare = { model.sharing(it) { copy } }
        signIn()
        model.openFile(4)

        ask()
        abandon()
        answer()

        assertNull(handed)
        assertFalse(copy.exists())
    }

    @Test
    fun aCopyMadeForSharingIsDroppedOnSignOut() = assertAbandonedCopyIsDropped(model::share, model::signOut)

    @Test
    fun aCopyMadeForTheViewerIsDroppedWhenTheDriveIsLeft() =
        assertAbandonedCopyIsDropped(model::openWith, model::switchDrive)

    @Test
    fun aCopyMadeForTheClipboardIsDroppedWhenTheDriveIsLeft() =
        assertAbandonedCopyIsDropped(model::copyImage, model::switchDrive)

    @Test
    fun aCopyMadeForSharingIsDroppedWhenAnotherFileIsAskedFor() = assertAbandonedCopyIsDropped(model::share) {
        model.onShare = { model.sharing(it) { throw java.io.IOException("only the first copy matters") } }
        model.openFile(5)
        model.share()
    }

    @Test
    fun aCopyStillWaitingWhenThePlayerMovesOnIsDropped() {
        val songs = object : Repository by repository {
            override val entries = listOf("a.mp3", "b.mp3", "c.mp3").mapIndexed { index, name ->
                Entry(index + 1, name, null, false, 10, LocalDate.of(2026, 12, 1), false)
            }
        }
        val model = AppModel(songs, executor, scope = CoroutineScope(main), io = io, copies = copies)
        val made = mutableMapOf<String, File>()
        model.onShare = { file ->
            val copy = File(Files.createTempDirectory("share").toFile(), file.name).apply { writeText("x") }
            made[file.name] = copy
            model.sharing(file) { copy }
        }
        model.qrScanned()
        model.openDrive(1)
        answer()
        model.openFile(1)
        model.openWith()
        answer()

        model.playNext()
        model.playNext()
        answer()

        assertEquals(made["c.mp3"], model.state.viewer)
        assertFalse(made.getValue("b.mp3").exists())
    }

    @Test
    fun aCopyStillBeingMadeDoesNotHoldUpAnotherFile() {
        val asked = mutableListOf<Int>()
        val shared = mutableListOf<String>()
        model.onShare = { file ->
            asked += file.id
            // Each copy in its own folder, as the real ones are.
            model.sharing(file) { File(Files.createTempDirectory("share").toFile(), file.name).apply { writeText("x") } }
        }
        model.onShareReady = { shared += it.name }
        // Both are handed to the phone's app; without one a PDF is shown here instead.
        model.hasDefaultApp = { true }
        signIn()
        model.openFile(4)
        model.openWith()
        model.back()

        model.openFile(5)
        assertFalse(state.opening)
        model.openWith()
        answer()

        assertEquals(listOf(4, 5), asked)
        assertEquals(listOf(state.file!!.name), shared)
        assertFalse(state.opening)
    }

    @Test
    fun anAddedDriveDoesNotOpenOnceItsScreenWasLeft() {
        model.qrScanned()
        answer()
        model.adopt(3)

        model.openDrive(1)
        model.switchDrive()
        answer()

        assertEquals(Screen.Drives, state.screen)
        assertTrue(state.drives.any { it.id == 3 })
    }

    @Test
    fun aSearchAskedBeforeADriveWasAddedDoesNotListItAgain() {
        val behind = object : Repository by repository {
            override fun discover() = listOf(FoundDrive(3, "TeleFS - Casa", supported = true, added = false))
        }
        val slow = AppModel(behind, executor, scope = CoroutineScope(main), io = io, copies = copies)
        slow.qrScanned()
        answer()
        slow.discover()
        slow.adopt(3)
        main.answerAll()

        copies.answerLast()
        answer()

        assertTrue(slow.state.found.isEmpty())
        assertFalse(slow.state.searching)
    }
}
