package io.github.bielxdh3.telefs.ui

import android.content.ClipboardManager
import android.content.Context
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertIsOff
import androidx.compose.ui.test.assertIsOn
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isToggleable
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTextInput
import io.github.bielxdh3.telefs.AppLock
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.FakeRepository
import io.github.bielxdh3.telefs.Repository
import io.github.bielxdh3.telefs.Screen
import io.github.bielxdh3.telefs.Tab
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import org.robolectric.shadows.ShadowDialog

/** Setting up recovery of a drive's password, and using it where the password is asked. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "en-rUS-w360dp-h640dp")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class RecoveryScreenTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    private val fake = FakeRepository()
    private var broken = false

    private val repository: Repository = object : Repository by fake {
        override fun recover(drive: Int, key: String?, newPassword: String): Boolean {
            if (broken) throw IllegalStateException("unreachable")
            return fake.recover(drive, key, newPassword)
        }
        override fun newRecoveryKey(drive: Int, password: String): String {
            if (broken) throw IllegalStateException("unreachable")
            return fake.newRecoveryKey(drive, password)
        }
    }

    private val model = AppModel(repository)

    private fun show() {
        var state by mutableStateOf(model.state)
        model.onChange = { state = it }
        rule.setContent { TeleFsTheme(false) { App(model, state, AppLock(false, { false }, { 0 }) {}) { _, _ -> {} } } }
    }

    /** The settings of the demonstration's encrypted drive. */
    private fun settings(drive: Int = 2) {
        model.qrScanned()
        model.openDrive(drive)
        if (drive == 2) model.unlockDrive(FakeRepository.DRIVE_PASSWORD)
        show()
        rule.runOnUiThread { model.select(Tab.Settings) }
    }

    private fun askedForThePassword() {
        model.qrScanned()
        model.openDrive(2)
        show()
    }

    private fun switch(label: String) = rule.onNode(isToggleable() and hasText(label))

    private fun field(label: String) = rule.onNode(hasSetTextAction() and hasText(label))

    private fun confirm(password: String = FakeRepository.DRIVE_PASSWORD) {
        field("Drive password").performTextInput(password)
        rule.onNodeWithText("Confirm").performClick()
    }

    private fun turnOnKey() {
        switch("Recovery key").performScrollTo().performClick()
        confirm()
    }

    private fun writtenDown() {
        switch("I wrote it down").performScrollTo().performClick()
        rule.onNodeWithText("Done").performScrollTo().performClick()
    }

    private val firstKey = "DEMO-7KQ2-M9XD-4TRB-HW8C-0001"

    private fun newPassword() {
        field("New password (6 or more)").performTextInput("novasenha")
        field("Repeat it").performTextInput("novasenha")
        rule.onNodeWithText("Save new password").performScrollTo().performClick()
    }

    @Test
    fun anUnencryptedDriveHasNoRecovery() {
        settings(drive = 1)

        rule.onNodeWithText("Password recovery").assertDoesNotExist()
        rule.onNodeWithText("Recovery key").assertDoesNotExist()
    }

    @Test
    fun everythingStartsOff() {
        settings()

        switch("Recovery key").performScrollTo().assertIsOff()
        switch("Trust this phone").performScrollTo().assertIsOff()
        rule.onNodeWithText("Require both").assertDoesNotExist()
    }

    @Test
    fun theKeyIsShownOnceAndOnlyClosesOnceWrittenDown() {
        settings()

        turnOnKey()

        rule.onNodeWithText(firstKey).assertIsDisplayed()
        rule.onNodeWithText("Done").assertIsNotEnabled()
        switch("I wrote it down").performScrollTo().performClick()
        rule.onNodeWithText("Done").assertIsEnabled().performClick()
        rule.onNodeWithText(firstKey).assertDoesNotExist()
        switch("Recovery key").performScrollTo().assertIsOn()
        assertFalse(model.state.toString().contains(firstKey))
    }

    @Test
    fun theKeyWindowStaysOutOfScreenshotsAndRecents() {
        settings()

        turnOnKey()
        rule.onNodeWithText(firstKey).assertExists()

        val flags = ShadowDialog.getLatestDialog().window!!.attributes.flags
        assertTrue(flags and WindowManager.LayoutParams.FLAG_SECURE != 0)
    }

    @Test
    fun theCopiedKeyIsMarkedSensitive() {
        settings()
        turnOnKey()

        rule.onNodeWithText("Copy").performScrollTo().performClick()

        val clip = (rule.activity.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager).primaryClip!!
        assertEquals(firstKey, clip.getItemAt(0).text.toString())
        assertTrue(clip.description.extras.getBoolean("android.content.extra.IS_SENSITIVE"))
    }

    @Test
    fun aWrongDrivePasswordMakesNoKey() {
        settings()

        switch("Recovery key").performScrollTo().performClick()
        confirm("errada")

        rule.onNodeWithText("Wrong current password.").assertExists()
        assertFalse(fake.recovery(2).key)
    }

    @Test
    fun aFailureFromTheRepositoryIsSaid() {
        broken = true
        settings()

        turnOnKey()

        rule.onNodeWithText("Not done. Try again.").assertExists()
        switch("Recovery key").assertIsOff()
    }

    @Test
    fun requiringBothWarnsAndShowsTheNewKey() {
        settings()
        turnOnKey()
        writtenDown()
        switch("Trust this phone").performScrollTo().performClick()
        confirm()

        switch("Require both").performScrollTo().assertIsOff().performClick()
        rule.onNodeWithText("loses everything", substring = true).assertExists()
        assertFalse(fake.recovery(2).both)
        confirm()

        rule.onNodeWithText("DEMO-7KQ2-M9XD-4TRB-HW8C-0002").assertExists()
        writtenDown()
        switch("Require both").assertIsOn()
    }

    @Test
    fun forgettingIsOfferedOnlyOnceRecoveryIsSetUp() {
        askedForThePassword()

        rule.onNodeWithText("Unlock").assertExists()
        rule.onNodeWithText("Forgot the password?").assertDoesNotExist()
    }

    @Test
    fun theKeyMustBeThereAndRight() {
        fake.newRecoveryKey(2, FakeRepository.DRIVE_PASSWORD)
        askedForThePassword()
        rule.onNodeWithText("Forgot the password?").performScrollTo().performClick()

        newPassword()
        rule.onNodeWithText("Enter the recovery key.").assertExists()

        field("Recovery key").performTextInput("nao-e-esta")
        rule.onNodeWithText("Save new password").performScrollTo().performClick()
        rule.onNodeWithText("Wrong recovery key.").assertExists()
        assertEquals(Screen.DrivePassword, model.state.screen)
    }

    @Test
    fun theRightKeySetsANewPasswordAndOpensTheDrive() {
        val key = fake.newRecoveryKey(2, FakeRepository.DRIVE_PASSWORD)
        askedForThePassword()
        rule.onNodeWithText("Forgot the password?").performScrollTo().performClick()

        field("Recovery key").performTextInput(key)
        newPassword()

        assertEquals(Screen.Main, model.state.screen)
    }

    @Test
    fun aTrustedPhoneAsksForNoKey() {
        fake.trustThisPhone(2, FakeRepository.DRIVE_PASSWORD, true)
        askedForThePassword()
        rule.onNodeWithText("Forgot the password?").performScrollTo().performClick()

        field("Recovery key").assertDoesNotExist()
        newPassword()

        assertEquals(Screen.Main, model.state.screen)
    }

    @Test
    fun aRecoveryTheRepositoryCannotDoIsSaid() {
        fake.trustThisPhone(2, FakeRepository.DRIVE_PASSWORD, true)
        broken = true
        askedForThePassword()
        rule.onNodeWithText("Forgot the password?").performScrollTo().performClick()

        newPassword()

        rule.onNodeWithText("Not done. Try again.").assertExists()
        assertEquals(Screen.DrivePassword, model.state.screen)
    }

    @Test
    fun aTypedKeyIsNotInTheSavedState() {
        fake.newRecoveryKey(2, FakeRepository.DRIVE_PASSWORD)
        model.qrScanned()
        model.openDrive(2)
        val restoration = StateRestorationTester(rule)
        restoration.setContent { TeleFsTheme(false) { SignInScreen(model, model.state) } }
        rule.onNodeWithText("Forgot the password?").performScrollTo().performClick()
        field("Recovery key").performTextInput("typed-secret")

        restoration.emulateSavedInstanceStateRestore()

        rule.onNodeWithText("typed-secret").assertDoesNotExist()
        field("Recovery key").assertExists()
    }

    @Test
    @Config(qualifiers = "pt-rBR-w320dp-h480dp")
    fun onASmallScreenTheKeyDialogStillReachesItsButton() {
        settings()
        switch("Chave de recuperação").performScrollTo().performClick()
        field("Senha do drive").performTextInput(FakeRepository.DRIVE_PASSWORD)
        rule.onNodeWithText("Confirmar").performClick()

        switch("Anotei a chave").performScrollTo().performClick()

        rule.onNodeWithText("Concluir").performScrollTo().assertIsDisplayed().assertIsEnabled()
    }
}
