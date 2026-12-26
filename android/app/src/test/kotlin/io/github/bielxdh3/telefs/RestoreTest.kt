package io.github.bielxdh3.telefs

import io.github.bielxdh3.telefs.upload.FakeUploadExecutor
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

// A recreated process: what the model kept goes into a new one.
class RestoreTest {
    private val model = AppModel()
    private val state get() = model.state

    private fun again(from: AppModel = model) = AppModel().also { it.restore(from.session) }

    // Leaving to read the code in Telegram must not start the sign-in over.
    @Test
    fun eachSignInStepComesBack() {
        model.useQr()
        assertEquals(Screen.Qr, again().state.screen)
        model.usePhone()
        model.sendCode("11987654321")
        assertEquals(Screen.Code, again().state.screen)
        model.submitCode(FakeRepository.CODE)
        assertEquals(Screen.Password, again().state.screen)
    }

    @Test
    fun theFolderTabSearchAndOpenFileComeBack() {
        model.qrScanned()
        model.openDrive(state.drives.first().id)
        val folder = state.visible().first { it.name == "Fotos" }
        model.open(folder.id)
        model.search("img_19")
        val file = state.visible().first()
        model.openFile(file.id)
        model.select(Tab.Settings)

        val restored = again().state

        assertEquals(Screen.Main, restored.screen)
        assertEquals(folder.id, restored.folderId)
        assertEquals("img_19", restored.query)
        assertEquals(file.id, restored.fileId)
        assertEquals(Tab.Settings, restored.tab)
    }

    @Test
    fun theNameSortComesBackAfterRepeatedProcessDeath() {
        model.qrScanned()
        model.openDrive(state.drives.first().id)
        model.toggleSort()

        assertEquals(true, again(again()).state.byName)
    }

    // The search of an encrypted drive is not kept; the rest waits for the password, through a second death too.
    @Test
    fun anEncryptedDriveReturnsToItsPlaceOnceUnlocked() {
        model.qrScanned()
        model.openDrive(state.drives.first { it.encrypted }.id)
        model.unlockDrive(FakeRepository.DRIVE_PASSWORD)
        val folder = state.visible().first { it.isFolder }
        model.open(folder.id)
        model.search("img")
        model.select(Tab.Uploads)

        val locked = again(again())
        assertEquals(Screen.DrivePassword, locked.state.screen)
        locked.unlockDrive(FakeRepository.DRIVE_PASSWORD)

        assertEquals(folder.id, locked.state.folderId)
        assertEquals(Tab.Uploads, locked.state.tab)
        assertEquals("", locked.state.query)
    }

    @Test
    fun leavingThePasswordScreenForgetsThePlace() {
        model.qrScanned()
        val locked = state.drives.first { it.encrypted }.id
        model.openDrive(locked)
        model.unlockDrive(FakeRepository.DRIVE_PASSWORD)
        model.select(Tab.Settings)

        val restored = again()
        restored.back()
        restored.openDrive(locked)
        restored.unlockDrive(FakeRepository.DRIVE_PASSWORD)

        assertEquals(Tab.Files, restored.state.tab)
        assertNull(restored.state.folderId)
    }

    @Test
    fun onlyAQueueWithNothingLeftClearsItsNotification() {
        val executor = FakeUploadExecutor { }
        val watched = AppModel(executor = executor)
        var cleared = 0
        watched.onEmptyQueue = { cleared++ }

        watched.reconcile()
        assertEquals(1, cleared)

        executor.add("a.mp4", 100)
        executor.pauseAll()
        watched.reconcile()
        assertEquals(1, cleared)
    }
}
