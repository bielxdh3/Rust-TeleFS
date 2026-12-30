package io.github.bielxdh3.telefs

import io.github.bielxdh3.telefs.upload.FakeUploadExecutor
import io.github.bielxdh3.telefs.upload.UploadExecutor
import java.util.Locale
import java.util.concurrent.Executors
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.job
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.telefs_android_bridge.Upload as Queued
import uniffi.telefs_android_bridge.UploadState

private const val MB = 1024L * 1024

class AppModelTest {
    private val fake = FakeUploadExecutor {}
    private val model = AppModel(executor = fake)
    private val state get() = model.state

    private fun signIn() {
        model.qrScanned()
        model.openDrive(state.drives.first().id)
    }

    /** A second of the service's sending, then the screen's look at it. */
    private fun second() {
        fake.step()
        model.tick()
    }

    private fun upload() = state.uploads.first { it.status != UploadStatus.Done }

    @Test
    fun signInStartsAtThePhoneNumberAndGoesThroughCodeAndPassword() {
        assertEquals(Screen.Phone, state.screen)
        model.sendCode("")
        assertEquals(SignInError.PhoneEmpty, state.error)
        model.sendCode("12")
        assertEquals(SignInError.PhoneInvalid, state.error)
        model.sendCode("11 98765-4321")
        assertEquals(Screen.Code, state.screen)
        assertNull(state.error)
        model.submitCode("00000")
        assertEquals(SignInError.CodeWrong, state.error)
        model.submitCode(FakeRepository.CODE)
        assertEquals(Screen.Password, state.screen)
        model.submitPassword("")
        assertEquals(SignInError.PasswordEmpty, state.error)
        model.submitPassword("demo")
        assertEquals(Screen.Drives, state.screen)
    }

    @Test
    fun typingClearsTheSignInError() {
        model.usePhone()
        model.sendCode("")
        model.editing()
        assertNull(state.error)
    }

    // Portuguese puts zero in the "one" plural class, which read "0 item".
    @Test
    fun noItemsAreCountedInThePlural() {
        assertEquals(2, itemsQuantity(0))
        assertEquals(1, itemsQuantity(1))
        assertEquals(7, itemsQuantity(7))
    }

    @Test
    fun backWalksTheSignInStepsAndStopsAtTheFirst() {
        model.usePhone()
        model.sendCode("11987654321")
        assertTrue(model.back())
        assertEquals(Screen.Phone, state.screen)
        assertFalse(model.back())
        model.useQr()
        assertTrue(model.back())
        assertEquals(Screen.Phone, state.screen)
    }

    @Test
    fun anAccountWithoutADriveCanCreateOne() {
        val empty = AppModel(FakeRepository(drives = emptyList()))
        empty.qrScanned()
        assertTrue(empty.state.drives.isEmpty())
        empty.createDrive()
        assertEquals(1, empty.state.drives.size)
    }

    @Test
    fun foldersOpenAndBackGoesUp() {
        signIn()
        model.select(Tab.Files)
        val folder = state.visible().first()
        assertTrue(folder.isFolder)
        model.open(folder.id)
        assertEquals(folder.id, state.folder?.id)
        assertTrue(state.visible().all { it.parent == folder.id })
        assertTrue(model.back())
        assertNull(state.folder)
    }

    @Test
    fun foldersComeFirstAndSearchNarrowsTheList() {
        signIn()
        val newest = state.visible()
        assertEquals(newest.sortedByDescending { it.isFolder }, newest)
        val files = newest.filter { !it.isFolder }
        assertEquals(files.sortedByDescending { it.modified }, files)
        model.toggleSort()
        val byName = state.visible().filter { !it.isFolder }.map { it.name.lowercase() }
        assertEquals(byName.sorted(), byName)
        model.search("img_2041")
        assertEquals(listOf("IMG_2041.jpg"), state.visible().map { it.name })
        model.search("nothing like this")
        assertTrue(state.visible().isEmpty())
    }

    @Test
    fun anUploadAdvancesOnlyWhileConnectedAndNotPaused() {
        signIn()
        model.addUpload()
        second()
        val sent = upload().sent
        assertTrue(sent > 0)
        model.togglePause(upload().id)
        second()
        assertEquals(sent, upload().sent)
        model.togglePause(upload().id)
        model.setOffline(true)
        model.tick()
        assertEquals(sent, upload().sent)
        model.setOffline(false)
        second()
        assertTrue(upload().sent > sent)
    }

    @Test
    fun cancelAsksFirstAndKeepingTheUploadChangesNothing() {
        signIn()
        model.addUpload()
        val id = upload().id
        model.askCancel(id)
        assertEquals(id, state.cancelling?.id)
        model.keepUpload()
        assertNull(state.cancelling)
        assertEquals(1, state.uploads.size)
        model.askCancel(id)
        model.confirmCancel()
        assertNull(state.cancelling)
        assertTrue(state.uploads.isEmpty())
    }

    @Test
    fun aFinishedUploadShowsUpInItsFolderAndCannotBeCancelled() {
        signIn()
        val folder = state.visible().first()
        model.open(folder.id)
        val before = state.visible().size
        model.addUpload()
        val id = upload().id
        model.askCancel(id)
        repeat(1000) { second() }
        assertNull(state.cancelling)
        assertEquals(UploadStatus.Done, state.uploads.single().status)
        assertEquals(before + 1, state.visible().size)
        model.askCancel(id)
        assertNull(state.cancelling)
    }

    @Test
    fun theSpeedWaitsForFiveSecondsOfSample() {
        signIn()
        model.addUpload()
        repeat(4) { second() }
        assertNull(upload().speed())
        second()
        assertTrue(upload().speed()!! > 0)
    }

    @Test
    fun partsAreCountedReallyButDrawnAsAtMostFortyMarks() {
        val big = Upload(1, "a", null, 3280 * MB, 1680 * MB)
        assertEquals(103, big.parts)
        assertEquals(52, big.partsSent)
        assertEquals(40, big.marks)
        assertEquals(1, Upload(2, "b", null, MB, 0).marks)
        assertEquals(51, big.percent)
    }

    @Test
    fun signingOutForgetsEverything() {
        signIn()
        model.addUpload()
        model.signOut()
        assertEquals(Screen.Phone, state.screen)
        assertTrue(state.uploads.isEmpty())
    }

    @Test
    fun aCancelledUploadCanBeSentAgainToItsFolder() {
        signIn()
        val folder = state.visible().first { it.isFolder }.id
        model.open(folder)
        model.addUpload()
        val cancelled = upload()
        assertNull(state.cancelled)
        model.askCancel(cancelled.id)
        model.confirmCancel()
        assertEquals(cancelled.name, state.cancelled?.name)
        model.open(state.entries.first { it.isFolder && it.id != folder }.id)

        model.sendAgain()

        assertNull(state.cancelled)
        val again = state.uploads.single()
        assertEquals(cancelled.name, again.name)
        assertEquals(cancelled.size, again.size)
        assertEquals(folder, again.folder)
        assertEquals(0L, again.sent)
    }

    // The service confirms the file while the question is still on the screen.
    @Test
    fun aFileThatFinishedBeforeTheYesIsNotSaidToBeCancelled() {
        signIn()
        model.addUpload()
        model.askCancel(upload().id)
        while (fake.uploads().single().state != UploadState.CONFIRMED) fake.step()

        model.confirmCancel()

        assertNull(state.cancelled)
        assertEquals(UploadStatus.Done, state.uploads.single().status)
        model.sendAgain()
        assertEquals(1, fake.uploads().size)
    }

    @Test
    fun signingOutForgetsTheCancelledUpload() {
        signIn()
        model.addUpload()
        model.askCancel(upload().id)
        model.confirmCancel()
        model.signOut()
        assertNull(state.cancelled)
    }

    @Test
    fun sizesFollowTheLocale() {
        assertEquals("0 B", formatSize(0, Locale.US))
        assertEquals("14 B", formatSize(14, Locale.US))
        assertEquals("1023 B", formatSize(1023, Locale.US))
        assertEquals("1 KB", formatSize(1024, Locale.US))
        assertEquals("92 KB", formatSize(92 * 1024, Locale.US))
        assertEquals("4.1 MB", formatSize(4300000, Locale.US))
        assertEquals("4,1 MB", formatSize(4300000, Locale.forLanguageTag("pt-BR")))
        assertEquals("3.2 GB", formatSize(3276 * MB, Locale.US))
    }

    @Test
    fun theScreenShowsWhatTheExecutorHolds() {
        signIn()
        fake.add("a.mp4", 100)
        model.tick()
        assertEquals(listOf("a.mp4"), state.uploads.map { it.name })
        // As the notification's buttons do.
        fake.pauseAll()
        model.tick()
        assertEquals(UploadStatus.Paused, upload().status)
        fake.resumeAll()
        model.tick()
        assertEquals(UploadStatus.Queued, upload().status)
    }

    // As on the PC, where the queue skips a paused job.
    @Test
    fun aPausedUploadDoesNotHoldTheQueue() {
        signIn()
        model.addUpload()
        model.addUpload()
        val (first, next) = state.uploads.map { it.id }
        model.togglePause(first)
        assertEquals(next, state.current?.id)
        second()
        assertTrue(state.uploads.single { it.id == next }.sent > 0)
        model.togglePause(next)
        assertEquals(first, state.current?.id)
    }

    // The screen may not have read a file back yet when it is told to forget the queue.
    @Test
    fun signingOutCancelsWhatTheScreenHasNotShownYet() {
        signIn()
        fake.add("a.mp4", 100)
        model.signOut()
        assertTrue(fake.uploads().isEmpty())
    }

    @Test
    fun aRecreatedProcessComesBackSignedIn() {
        assertNull(model.session)
        model.qrScanned()
        fun again() = AppModel().also { it.restore(model.session) }.state

        assertEquals(Screen.Drives, again().screen)
        val (locked, open) = state.drives.partition { it.encrypted }
        model.openDrive(open.first().id)
        assertEquals(Screen.Main, again().screen)
        assertEquals(open.first(), again().drive)
        assertFalse(again().entries.isEmpty())
        model.signOut()
        assertNull(model.session)
        assertEquals(Screen.Phone, again().screen)
        // The drive's password is not kept: it is asked for again.
        model.qrScanned()
        model.openDrive(locked.first().id)
        model.unlockDrive(FakeRepository.DRIVE_PASSWORD)
        assertEquals(Screen.DrivePassword, again().screen)
        assertTrue(again().entries.isEmpty())
    }

    @Test
    fun aRealQueueShowsItsSpeedOverTheTimeItWasWatched() {
        var now = 0L
        var sent = 40 * MB
        val real = object : UploadExecutor by fake {
            override fun uploads() = listOf(
                Queued(1uL, ByteArray(16), "a.mp4", (100 * MB).toULong(), sent.toULong(), UploadState.SENDING),
            )
        }
        val model = AppModel(executor = real, clock = { now })
        model.qrScanned()
        model.openDrive(model.state.drives.first().id)
        model.tick()
        now = 10_000
        sent = 60 * MB
        model.tick()
        // What was sent before it was watched says nothing about how fast it goes.
        assertEquals(2 * MB, model.state.uploads.single().speed())
    }

    @Test
    fun aSendThatLeftTheQueueIsTimedAfreshWhenItComesBack() {
        var now = 0L
        var sent = 40 * MB
        var listed = true
        val real = object : UploadExecutor by fake {
            override fun uploads() = if (listed) {
                listOf(Queued(1uL, ByteArray(16), "a.mp4", (100 * MB).toULong(), sent.toULong(), UploadState.SENDING))
            } else {
                emptyList()
            }
        }
        val model = AppModel(executor = real, clock = { now })
        model.qrScanned()
        model.openDrive(model.state.drives.first().id)
        model.tick()
        // Another drive's queue is shown for a while, then this one's again.
        listed = false
        model.tick()
        now = 100_000
        listed = true
        model.tick()
        now = 110_000
        sent = 60 * MB
        model.tick()

        assertEquals(2 * MB, model.state.uploads.single().speed())
    }

    @Test
    fun theScreenNeverCallsTheExecutorOnItsOwnThread() {
        val caller = Thread.currentThread()
        val threads = mutableSetOf<Thread>()
        fun seen() {
            threads.add(Thread.currentThread())
        }
        val watched = object : UploadExecutor by fake {
            override fun uploads() = fake.uploads().also { seen() }
            override fun pause(upload: Queued) = fake.pause(upload).also { seen() }
            override fun resume(upload: Queued) = fake.resume(upload).also { seen() }
            override fun cancel(upload: Queued) = fake.cancel(upload).also { seen() }
        }
        Executors.newSingleThreadExecutor().asCoroutineDispatcher().use { io ->
            runBlocking {
                val scope = CoroutineScope(coroutineContext + Job(coroutineContext.job))
                suspend fun done() = scope.coroutineContext.job.children.forEach { it.join() }
                val model = AppModel(executor = watched, scope = scope, io = io)
                model.qrScanned()
                model.openDrive(model.state.drives.first().id)
                done()
                val id = fake.add("a.mp4", 100)
                model.tick()
                done()
                model.togglePause(id)
                done()
                assertEquals(UploadStatus.Paused, model.state.uploads.single().status)
                fake.fail(id.toULong())
                model.tick()
                done()
                model.retryUpload(id)
                done()
                assertEquals(UploadStatus.Queued, model.state.uploads.single().status)
                model.askCancel(id)
                model.confirmCancel()
                done()
                assertTrue(model.state.uploads.isEmpty())
                scope.coroutineContext.job.cancel()
            }
        }
        assertTrue(threads.isNotEmpty())
        assertFalse(caller in threads)
    }

    @Test
    fun theScreensButtonsActOnTheExecutor() {
        signIn()
        model.addUpload()
        model.addUpload()
        val (first, second) = state.uploads.map { it.id }
        model.togglePause(second)
        assertEquals(listOf(UploadState.QUEUED, UploadState.PAUSED), fake.uploads().map { it.state })
        model.togglePause(second)
        assertEquals(listOf(UploadState.QUEUED, UploadState.QUEUED), fake.uploads().map { it.state })
        model.askCancel(first)
        model.confirmCancel()
        assertEquals(listOf(second), fake.uploads().map { it.id.toInt() })
        model.signOut()
        assertTrue(fake.uploads().isEmpty())
    }

    @Test
    fun aFailedUploadCanBeTriedAgainFromTheScreen() {
        signIn()
        model.addUpload()
        fake.fail(fake.uploads().single().id)
        model.tick()
        assertEquals(UploadStatus.Failed, upload().status)
        model.retryUpload(upload().id)
        assertEquals(UploadStatus.Queued, upload().status)
    }

    @Test
    fun theServiceIsAskedForAfterEveryChangeFromTheScreen() {
        val asked = mutableListOf<Boolean>()
        model.onUploadAction = { asked += it }
        signIn()
        model.signOut()
        assertTrue(asked.isEmpty())
        signIn()
        model.addUpload()
        model.togglePause(upload().id)
        model.togglePause(upload().id)
        model.setOffline(true)
        model.setOffline(false)
        model.askCancel(upload().id)
        model.confirmCancel()
        // True only for a new upload, which is when the notification permission is asked for.
        assertEquals(listOf(true, false, false, false, false), asked)
    }
}
