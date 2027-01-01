package io.github.bielxdh3.telefs.ui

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
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTextInput
import io.github.bielxdh3.telefs.AppLock
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.FakeRepository
import io.github.bielxdh3.telefs.R
import io.github.bielxdh3.telefs.Repository
import io.github.bielxdh3.telefs.Screen
import io.github.bielxdh3.telefs.Tab
import kotlin.coroutines.CoroutineContext
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import uniffi.telefs_android_bridge.BridgeException

/** Runs at once until [hold], then keeps the calls until [release], as a slow network does. */
private class Slow : CoroutineDispatcher() {
    private val waiting = ArrayDeque<Runnable>()
    var hold = false

    override fun dispatch(context: CoroutineContext, block: Runnable) {
        if (hold) waiting += block else block.run()
    }

    fun release() {
        hold = false
        while (waiting.isNotEmpty()) waiting.removeFirst().run()
    }
}

/** What the screens do with the answers the real engine gives. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "en-rUS-w360dp-h640dp")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class RecoveryWiringTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    private val fake = FakeRepository()
    private var refusal: String? = null
    private var reaches = true
    private var cancels = 0

    private fun refuse() {
        refusal?.let { throw BridgeException.Failed(it, null) }
    }

    private val repository: Repository = object : Repository by fake {
        override fun newRecoveryKey(drive: Int, password: String): String {
            refuse()
            return fake.newRecoveryKey(drive, password)
        }

        override fun recover(drive: Int, key: String?, newPassword: String): Boolean {
            refuse()
            return fake.recover(drive, key, newPassword) && reaches
        }

        override fun cancelRecovery() {
            cancels++
        }
    }

    private val slow = Slow()
    private val model = AppModel(repository, scope = kotlinx.coroutines.CoroutineScope(Dispatchers.Unconfined), io = Dispatchers.Unconfined, copies = slow)

    private val password = FakeRepository.DRIVE_PASSWORD

    private fun show() {
        var state by mutableStateOf(model.state)
        model.onChange = { state = it }
        rule.setContent { TeleFsTheme(false) { App(model, state, AppLock(false, { false }, { 0 }) {}) { _, _ -> {} } } }
    }

    private fun settings() {
        model.qrScanned()
        model.openDrive(2)
        model.unlockDrive(password)
        show()
        rule.runOnUiThread { model.select(Tab.Settings) }
        // The section reads the drive when it is first drawn: before a test holds the calls.
        rule.waitForIdle()
    }

    private fun askedForThePassword() {
        model.qrScanned()
        model.openDrive(2)
        show()
        rule.onNodeWithText("Forgot the password?").performScrollTo().performClick()
    }

    private fun switch(label: String) = rule.onNode(isToggleable() and hasText(label))

    private fun field(label: String) = rule.onNode(hasSetTextAction() and hasText(label))

    private fun confirm() {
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

    private fun newPassword(text: String = "novasenha") {
        field("New password (6 or more)").performTextInput(text)
        field("Repeat it").performTextInput(text)
    }

    private fun save() = rule.onNodeWithText("Save new password").performScrollTo()

    private fun key(number: Int) = "DEMO-7KQ2-M9XD-4TRB-HW8C-%04d".format(number)

    private fun requireBoth() {
        fake.newRecoveryKey(2, password)
        fake.confirmRecoveryKey(2)
        fake.trustThisPhone(2, password, true)
        fake.requireBoth(2, password, true)
        fake.confirmRecoveryKey(2)
    }

    private fun refused(code: String, says: String) {
        refusal = code
        settings()
        turnOnKey()
        rule.onNodeWithText(says).performScrollTo().assertIsDisplayed()
    }

    @Test
    fun nothingOnThePhoneIsSaid() = refused("key_unavailable", "This phone has nothing to recover with.")

    @Test
    fun noKeySetUpIsSaid() = refused("not_found", "This drive has no recovery key.")

    @Test
    fun damagedDataIsSaid() = refused("integrity", "The recovery data is damaged.")

    @Test
    fun aDrivePublishedElsewhereIsSaid() =
        refused("read_only", "Only the device that publishes this drive can change this.")

    @Test
    fun pendingUploadsAreSaid() = refused("wrong_state", "Wait for the uploads to finish.")

    @Test
    fun aMistypedKeyIsToldFromAWrongOne() {
        fake.newRecoveryKey(2, password)
        refusal = "invalid_name"
        askedForThePassword()
        field("Recovery key").performTextInput("abcd")
        newPassword()

        save().performClick()

        rule.onNodeWithText("That key was typed wrong.").assertExists()
    }

    @Test
    fun whileBothAreRequiredNeitherIsOfferedToBeTurnedOff() {
        requireBoth()
        settings()

        switch("Recovery key").performScrollTo().assertIsOn().assertIsNotEnabled()
        switch("Trust this phone").performScrollTo().assertIsOn().assertIsNotEnabled()
        switch("Require both").performScrollTo().assertIsOn().assertIsEnabled()
    }

    @Test
    fun turningBothOffShowsANewKeyThatReplacesTheWrittenOne() {
        requireBoth()
        settings()

        switch("Require both").performScrollTo().performClick()
        rule.onNodeWithText("The key you have now stops working.").assertExists()
        confirm()

        rule.onNodeWithText(key(3)).assertIsDisplayed()
        writtenDown()
        switch("Require both").assertIsOff()
        switch("Recovery key").assertIsOn().assertIsEnabled()
    }

    @Test
    fun aKeyNeverConfirmedIsNotShownAsOn() {
        fake.newRecoveryKey(2, password)
        settings()

        switch("Recovery key").performScrollTo().assertIsOff()
        rule.onNodeWithText("The last recovery key was not confirmed. Create a new one.").assertExists()

        switch("Recovery key").performClick()
        confirm()
        writtenDown()

        switch("Recovery key").performScrollTo().assertIsOn()
        rule.onNodeWithText("The last recovery key was not confirmed. Create a new one.").assertDoesNotExist()
    }

    @Test
    fun requiringBothWithAKeyNobodySawIsNotShownAsOn() {
        requireBoth()
        fake.requireBoth(2, password, false)
        fake.requireBoth(2, password, true)
        settings()

        switch("Recovery key").performScrollTo().assertIsOff().assertIsEnabled()
        rule.onNodeWithText("Require both").assertDoesNotExist()
    }

    // It may have been written down just before the app died.
    @Test
    fun anUnconfirmedKeyCanStillBeUsedWhereThePasswordIsAsked() {
        fake.newRecoveryKey(2, password)
        askedForThePassword()

        field("Recovery key").performTextInput(key(1))
        newPassword()
        save().performClick()

        assertEquals(Screen.Main, model.state.screen)
    }

    @Test
    fun aPasswordOnlyThisPhoneHasIsSaid() {
        fake.trustThisPhone(2, password, true)
        reaches = false
        askedForThePassword()
        newPassword()

        save().performClick()

        rule.onNodeWithText("The new password works only on this phone for now.").assertIsDisplayed()
        rule.onNodeWithText("Done").performClick()
        rule.onNodeWithText("The new password works only on this phone for now.").assertDoesNotExist()
        assertEquals(Screen.Main, model.state.screen)
    }

    @Test
    fun aCallOnItsWayCanBeCancelled() {
        settings()
        slow.hold = true
        turnOnKey()

        switch("Recovery key").assertIsNotEnabled()
        rule.onNodeWithText("Cancel").performScrollTo().performClick()

        assertEquals(1, cancels)
    }

    @Test
    fun signingOutCancelsTheCallOnItsWay() {
        settings()
        slow.hold = true
        turnOnKey()

        rule.runOnUiThread { model.signOut() }

        assertEquals(1, cancels)
    }

    @Test
    fun theNewKeyIsShownEvenAfterLeavingForTheDrives() {
        settings()
        slow.hold = true
        turnOnKey()

        rule.runOnUiThread {
            model.switchDrive()
            slow.release()
        }

        rule.onNodeWithText(key(1)).assertIsDisplayed()
    }

    @Test
    fun aRecoveryAnsweredAfterLeavingDoesNotBringTheDriveBack() {
        fake.trustThisPhone(2, password, true)
        askedForThePassword()
        newPassword()
        slow.hold = true
        save().performClick()

        rule.runOnUiThread {
            model.back()
            slow.release()
        }

        assertEquals(Screen.Drives, model.state.screen)
    }

    @Test
    fun withoutANetworkNothingIsOffered() {
        settings()

        rule.runOnUiThread { model.setOffline(true) }

        switch("Recovery key").performScrollTo().assertIsNotEnabled()
    }

    // Three characters, though six units to Kotlin: the engine would refuse them.
    @Test
    fun aPasswordOfThreeCharactersIsNotSent() {
        fake.trustThisPhone(2, password, true)
        askedForThePassword()

        newPassword("\uD83D\uDE00".repeat(3))

        save().assertIsNotEnabled()
    }

    @Test
    fun aForgottenPasswordIsOnlySaidToBeLostWithoutRecovery() {
        assertTrue(rule.activity.getString(R.string.password_lost).startsWith("Without password recovery set up"))
        assertTrue(rule.activity.getString(R.string.password_add_warning).contains("Without password recovery set up"))
    }
}
