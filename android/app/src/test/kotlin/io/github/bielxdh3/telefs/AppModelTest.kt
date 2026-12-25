package io.github.bielxdh3.telefs

import java.util.Locale
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

private const val MB = 1024L * 1024

class AppModelTest {
    private val model = AppModel()
    private val state get() = model.state

    private fun signIn() {
        model.qrScanned()
        model.openDrive(state.drives.first().id)
    }

    private fun upload() = state.uploads.first { it.status != UploadStatus.Done }

    @Test
    fun signInStartsAtTheQrCodeAndGoesThroughPhoneCodeAndPassword() {
        assertEquals(Screen.Qr, state.screen)
        model.usePhone()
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
        assertTrue(model.back())
        assertEquals(Screen.Qr, state.screen)
        assertFalse(model.back())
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
        val folder = state.visible().first()
        assertTrue(folder.isFolder)
        model.open(folder.id)
        assertEquals(folder.id, state.folder?.id)
        assertTrue(state.visible().all { it.parent == folder.id })
        assertTrue(model.back())
        assertNull(state.folder)
    }

    @Test
    fun foldersComeFirstAndSearchStaysInTheCurrentFolder() {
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
        model.tick()
        val sent = upload().sent
        assertTrue(sent > 0)
        model.togglePause(upload().id)
        model.tick()
        assertEquals(sent, upload().sent)
        model.togglePause(upload().id)
        model.setOffline(true)
        model.tick()
        assertEquals(sent, upload().sent)
        model.setOffline(false)
        model.tick()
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
        repeat(1000) { model.tick() }
        assertNull(state.cancelling)
        assertEquals(UploadStatus.Done, state.uploads.single().status)
        assertEquals(before + 1, state.visible().size)
        model.askCancel(id)
        assertNull(state.cancelling)
    }

    @Test
    fun theTimeLeftWaitsForFiveSecondsOfSample() {
        signIn()
        model.addUpload()
        repeat(4) { model.tick() }
        assertNull(upload().secondsLeft())
        model.tick()
        assertTrue(upload().secondsLeft()!! > 0)
    }

    @Test
    fun partsAreCountedReallyButDrawnAsAtMostFortyMarks() {
        val big = Upload(1, "a", null, 3280 * MB, 1680 * MB)
        assertEquals(410, big.parts)
        assertEquals(210, big.partsSent)
        assertEquals(40, big.marks)
        assertEquals(1, Upload(2, "b", null, MB, 0).marks)
        assertEquals(51, big.percent)
    }

    @Test
    fun signingOutForgetsEverything() {
        signIn()
        model.addUpload()
        model.signOut()
        assertEquals(Screen.Qr, state.screen)
        assertTrue(state.uploads.isEmpty())
    }

    @Test
    fun sizesFollowTheLocale() {
        assertEquals("92 KB", formatSize(92 * 1024, Locale.US))
        assertEquals("4.1 MB", formatSize(4300000, Locale.US))
        assertEquals("4,1 MB", formatSize(4300000, Locale.forLanguageTag("pt-BR")))
        assertEquals("3.2 GB", formatSize(3276 * MB, Locale.US))
    }
}
