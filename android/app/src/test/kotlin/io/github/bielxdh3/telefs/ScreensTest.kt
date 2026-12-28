package io.github.bielxdh3.telefs

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ScreensTest {
    private val model = AppModel()
    private val state get() = model.state

    private fun signIn() {
        model.qrScanned()
        model.openDrive(state.drives.first().id)
    }

    private fun entry(name: String) = state.entries.single { it.name == name }

    @Test
    fun theQrCodeExpiresAfterAMinuteAndCanBeRenewed() {
        model.useQr()
        repeat(QR_SECONDS - 1) { model.tick() }
        assertFalse(state.qrExpired)
        model.tick()
        assertTrue(state.qrExpired)
        model.qrScanned()
        assertEquals(Screen.Qr, state.screen)
        model.newQr()
        assertFalse(state.qrExpired)
    }

    @Test
    fun anEncryptedDriveAsksForItsOwnPassword() {
        model.qrScanned()
        val locked = state.drives.single { it.encrypted }
        model.openDrive(locked.id)
        assertEquals(Screen.DrivePassword, state.screen)
        assertEquals(locked, state.drive)
        model.unlockDrive("")
        assertEquals(SignInError.PasswordEmpty, state.error)
        model.unlockDrive("nope")
        assertEquals(SignInError.DrivePasswordWrong, state.error)
        assertTrue(state.entries.isEmpty())
        assertTrue(model.back())
        assertEquals(Screen.Drives, state.screen)
        model.openDrive(locked.id)
        model.unlockDrive(FakeRepository.DRIVE_PASSWORD)
        assertEquals(Screen.Main, state.screen)
        assertFalse(state.entries.isEmpty())
    }

    @Test
    fun signingInOfflineFailsAndRetryReturnsOnceConnected() {
        model.setOffline(true)
        model.qrScanned()
        assertTrue(state.connectionFailed)
        assertEquals(Screen.Phone, state.screen)
        model.retryConnection()
        assertTrue(state.connectionFailed)
        model.setOffline(false)
        model.retryConnection()
        assertFalse(state.connectionFailed)
        assertEquals(Screen.Phone, state.screen)
    }

    @Test
    fun backLeavesTheConnectionError() {
        model.setOffline(true)
        model.qrScanned()
        assertTrue(model.canGoBack)
        assertTrue(model.back())
        assertFalse(state.connectionFailed)
    }

    @Test
    fun aCatalogThatDoesNotOpenCanBeTriedAgain() {
        signIn()
        model.setCatalogError(true)
        assertTrue(state.catalogError)
        model.retryCatalog()
        assertFalse(state.catalogError)
    }

    @Test
    fun aFileOpensItsDetailAndBackClosesIt() {
        signIn()
        model.select(Tab.Files)
        val file = entry("Contrato aluguel.pdf")
        model.openFile(file.id)
        assertEquals(file, state.file)
        assertTrue(model.back())
        assertNull(state.file)
    }

    @Test
    fun downloadingKeepsTheFileOnThePhoneButNotWhileOffline() {
        signIn()
        val id = entry("Contrato aluguel.pdf").id
        // The system picker answers at once and the copy succeeds.
        model.onSave = { model.saving(it.id) {} }
        model.openFile(id)
        model.setOffline(true)
        model.download()
        assertFalse(state.file!!.onPhone)
        model.setOffline(false)
        model.download()
        assertTrue(state.file!!.onPhone)
        assertEquals(FileNote.Downloaded, state.fileNote)
        model.back()
        model.openFile(id)
        assertNull(state.fileNote)
    }

    @Test
    fun deletingAFolderAsksFirstAndTakesEverythingInside() {
        signIn()
        val folder = entry("Fotos")
        model.open(folder.id)
        model.addUpload()
        model.askDeleteFolder()
        assertTrue(state.deletingFolder)
        model.keepFolder()
        assertFalse(state.deletingFolder)
        assertEquals(folder, state.folder)
        model.askDeleteFolder()
        model.deleteFolder()
        assertFalse(state.deletingFolder)
        assertNull(state.folder)
        assertTrue(state.entries.none { it.id == folder.id || it.parent == folder.id })
        assertTrue(state.uploads.isEmpty())
    }

    @Test
    fun theRootCannotBeDeleted() {
        signIn()
        model.askDeleteFolder()
        assertFalse(state.deletingFolder)
    }

    @Test
    fun fileKindsComeFromTheExtension() {
        assertEquals(FileKind.Image, fileKind("IMG_1.JPG"))
        assertEquals(FileKind.Pdf, fileKind("a.pdf"))
        assertEquals(FileKind.Sheet, fileKind("a.xlsx"))
        assertEquals(FileKind.Video, fileKind("VID_1.mp4"))
        assertEquals(FileKind.Other, fileKind("notes"))
        assertEquals("XLS", extensionLabel("a.xlsx"))
        assertEquals("", extensionLabel("notes"))
    }
}
