package io.github.bielxdh3.telefs.ui

import androidx.activity.ComponentActivity
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertHeightIsAtLeast
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isDialog
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.unit.dp
import io.github.bielxdh3.telefs.AppLock
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.FakeRepository
import io.github.bielxdh3.telefs.PickedFile
import io.github.bielxdh3.telefs.Screen
import io.github.bielxdh3.telefs.Tab
import io.github.bielxdh3.telefs.upload.FakeUploadExecutor
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/** Signing out asks first, and another drive can be chosen without signing out. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "en-rUS-w360dp-h640dp")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class SignOutAndSwitchTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    private val executor = FakeUploadExecutor {}
    private val model = AppModel(executor = executor)

    private fun signIn() {
        model.qrScanned()
        model.openDrive(1)
    }

    private fun queue(vararg names: String) = model.addFiles { names.map { PickedFile(it, 1_000) } }

    private fun show() {
        var state by mutableStateOf(model.state)
        model.onChange = { state = it }
        rule.setContent { App(model, state, AppLock(false, { false }, { 0 }) {}) { _, _ -> {} } }
    }

    private fun tap(text: String) {
        rule.onNodeWithText(text).performScrollTo().performClick()
        rule.waitForIdle()
    }

    private fun tapInDialog(text: String) {
        rule.onNode(hasText(text) and hasAnyAncestor(isDialog())).performClick()
        rule.waitForIdle()
    }

    @Test
    fun signingOutAsksFirstAndSaysHowManyUploadsWillBeLost() {
        signIn()
        queue("a.mp4", "b.mp4")
        model.select(Tab.Settings)
        show()

        tap("Sign out")

        assertEquals(Screen.Main, model.state.screen)
        assertEquals(2, executor.uploads().size)
        rule.onNodeWithText("Sign out?").assertExists()
        rule.onNodeWithText("2 uploads that have not finished will be lost.", substring = true).assertExists()

        tapInDialog("Stay signed in")
        rule.onNodeWithText("Sign out?").assertDoesNotExist()
        assertEquals(2, executor.uploads().size)

        tap("Sign out")
        tapInDialog("Sign out")
        assertEquals(Screen.Phone, model.state.screen)
        assertTrue(executor.uploads().isEmpty())
    }

    @Test
    fun aFinishedUploadIsNotCountedAsLost() {
        signIn()
        queue("a.mp4")
        executor.step()
        model.tick()
        model.select(Tab.Settings)
        show()

        tap("Sign out")

        rule.onNodeWithText("Sign out?").assertExists()
        rule.onNodeWithText("will be lost", substring = true).assertDoesNotExist()
    }

    @Test
    @Config(qualifiers = "pt-rBR-w360dp-h640dp")
    fun theSignOutQuestionIsInPortuguese() {
        signIn()
        queue("a.mp4")
        model.select(Tab.Settings)
        show()

        tap("Sair da conta")

        rule.onNodeWithText("Sair da conta?").assertExists()
        rule.onNodeWithText("1 envio não concluído será perdido.", substring = true).assertExists()
        rule.onNodeWithText("Continuar na conta").assertExists()
    }

    @Test
    fun anotherDriveIsChosenFromSettingsAndBackReturns() {
        signIn()
        queue("a.mp4")
        model.select(Tab.Settings)
        show()

        rule.onNodeWithText("Switch drive").performScrollTo().assertHeightIsAtLeast(48.dp)
        tap("Switch drive")

        assertEquals(Screen.Drives, model.state.screen)
        assertEquals(1, executor.uploads().size)
        rule.onNodeWithText("TeleFS - Trabalho").assertExists()
        rule.onNodeWithContentDescription("Back").assertHeightIsAtLeast(48.dp).performClick()
        rule.waitForIdle()

        assertEquals(Screen.Main, model.state.screen)
        assertEquals(1, model.state.drive?.id)
        assertEquals(Tab.Settings, model.state.tab)
    }

    @Test
    fun backingOutOfAnotherDrivesPasswordReturnsToTheOpenOne() {
        signIn()
        model.select(Tab.Settings)
        show()
        tap("Switch drive")
        tap("TeleFS - Trabalho")
        assertEquals(Screen.DrivePassword, model.state.screen)

        model.back()
        model.back()

        assertEquals(Screen.Main, model.state.screen)
        assertEquals(1, model.state.drive?.id)
    }

    @Test
    fun aCancelledUploadIsNotOfferedOnAnotherDrive() {
        signIn()
        queue("a.mp4")
        model.askCancel(model.state.uploads.single().id)
        model.confirmCancel()
        model.select(Tab.Settings)
        show()

        tap("Switch drive")
        tap("TeleFS - Trabalho")
        model.unlockDrive(FakeRepository.DRIVE_PASSWORD)

        assertEquals(2, model.state.drive?.id)
        assertNull(model.state.cancelled)
    }

    private fun openOtherDrive() {
        model.openDrive(2)
        model.unlockDrive(FakeRepository.DRIVE_PASSWORD)
    }

    @Test
    fun deletingAFolderKeepsTheUploadsOfAnotherDrive() {
        signIn()
        model.open(1)
        queue("a.mp4")
        openOtherDrive()
        model.open(1)

        model.askDeleteFolder()
        model.deleteFolder()

        assertEquals(1, executor.uploads().size)
    }

    @Test
    fun aFinishedUploadShowsOnlyOnItsOwnDrive() {
        signIn()
        queue("a.mp4")
        executor.step()
        openOtherDrive()
        model.tick()
        assertTrue(model.state.entries.none { it.name == "a.mp4" })

        model.openDrive(1)
        assertTrue(model.state.entries.any { it.name == "a.mp4" })
    }

    // The queue outlives the screens: a new model has to learn each upload's drive from it.
    @Test
    fun aRecreatedModelKeepsAFinishedUploadOnItsOwnDrive() {
        signIn()
        queue("a.mp4")
        executor.step()
        val again = AppModel(executor = executor)
        again.qrScanned()

        again.openDrive(2)
        again.unlockDrive(FakeRepository.DRIVE_PASSWORD)
        assertTrue(again.state.entries.none { it.name == "a.mp4" })

        again.openDrive(1)
        assertTrue(again.state.entries.any { it.name == "a.mp4" })
    }

    @Test
    fun aFileCancelledAfterSwitchingIsSentAgainToItsOwnDrive() {
        signIn()
        model.open(1)
        queue("a.mp4")
        openOtherDrive()
        model.tick()
        model.askCancel(model.state.uploads.single().id)
        model.confirmCancel()

        model.sendAgain()
        executor.step()
        model.tick()

        assertTrue(model.state.entries.none { it.name == "a.mp4" })
        model.openDrive(1)
        assertTrue(model.state.entries.any { it.name == "a.mp4" && it.parent == 1 })
    }

    @Test
    fun theDestinationOfAnotherDrivesUploadIsThatDrive() {
        signIn()
        model.open(1)
        queue("a.mp4")
        openOtherDrive()
        model.tick()
        model.select(Tab.Uploads)
        show()

        rule.onNodeWithText("to TeleFS").assertExists()
        rule.onNodeWithText("to Fotos").assertDoesNotExist()
    }

    private fun recreated() = AppModel(executor = executor).also {
        it.qrScanned()
        it.openDrive(1)
    }

    @Test
    fun aRecreatedModelKeepsTheFolderOfAnUpload() {
        signIn()
        model.open(1)
        queue("a.mp4")

        val again = recreated()
        assertEquals(1, again.state.uploads.single().folder)
        executor.step()
        again.tick()

        assertEquals(1, again.state.entries.single { it.name == "a.mp4" }.parent)
    }

    @Test
    fun aRecreatedModelCancelsTheUploadsOfADeletedFolder() {
        signIn()
        model.open(1)
        queue("a.mp4")
        val again = recreated()

        again.open(1)
        again.askDeleteFolder()
        again.deleteFolder()

        assertTrue(executor.uploads().isEmpty())
    }

    // The speed and the time left are worked out from it.
    @Test
    fun aRecreatedModelKeepsHowLongAnUploadHasBeenSending() {
        signIn()
        model.addFiles { listOf(PickedFile("big.mp4", 100_000_000)) }
        repeat(6) {
            executor.step()
            model.tick()
        }
        assertEquals(6, model.state.uploads.single().seconds)

        assertEquals(6, recreated().state.uploads.single().seconds)
    }
}
