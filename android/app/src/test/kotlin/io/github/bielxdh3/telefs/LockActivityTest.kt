package io.github.bielxdh3.telefs

import android.app.Activity
import android.app.KeyguardManager
import android.content.Context
import android.hardware.biometrics.BiometricPrompt
import android.os.Bundle
import android.os.Looper
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createEmptyComposeRule
import androidx.compose.ui.test.performClick
import androidx.lifecycle.ViewModelProvider
import io.github.bielxdh3.telefs.ui.showPromptError
import io.github.bielxdh3.telefs.upload.FakeUploadExecutor
import io.github.bielxdh3.telefs.upload.UploadExecutor
import io.github.bielxdh3.telefs.upload.UploadHost
import kotlinx.coroutines.Dispatchers
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.shadows.ShadowToast

private const val CONFIRM = "android.app.action.CONFIRM_DEVICE_CREDENTIAL"

// For the Android 10 tests, whose activity builds the real engine: the extra package gives them a
// class loader no other test uses. UniFFI's callback tables are one per process and answer the
// loader that set them last, so the engine is only built in a loader that sets them then.
private const val OWN_LOADER = "io.github.bielxdh3.telefs.ownloader"

/** The app lock as the activity runs it. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "w360dp-h640dp")
class LockActivityTest {
    @get:Rule
    val rule = createEmptyComposeRule()

    private val app get() = RuntimeEnvironment.getApplication()
    private lateinit var previous: UploadExecutor

    @Before
    fun setUp() {
        previous = UploadHost.executor
        UploadHost.executor = FakeUploadExecutor { }
        UploadHost.io = Dispatchers.Main
        shadowOf(app.getSystemService(KeyguardManager::class.java)).setIsDeviceSecure(true)
    }

    @After
    fun restoreTheHost() {
        UploadHost.executor = previous
        UploadHost.io = Dispatchers.IO
    }

    private fun idle() {
        rule.waitForIdle()
        shadowOf(Looper.getMainLooper()).idle()
    }

    private fun turnTheLockOn() {
        app.getSharedPreferences(MainActivity.PREFS, Context.MODE_PRIVATE).edit()
            .putBoolean(MainActivity.APP_LOCK, true).commit()
    }

    private fun open() = Robolectric.buildActivity(MainActivity::class.java).setup().also { idle() }

    private fun Activity.lock() = ViewModelProvider(this as MainActivity)[AppViewModel::class.java].lock(this)

    // The upload notification can put a second activity over the first one's picker.
    @Test
    fun aLockTurnedOnInAnotherActivityIsSeenByThisOne() {
        val first = open()
        first.pause().stop()
        val second = open()
        second.get().lock().set(true)

        first.restart().start()

        assertTrue(first.get().lock().enabled)
    }

    @Test
    fun theSystemsReasonForGivingUpIsShown() {
        app.showPromptError(BiometricPrompt.BIOMETRIC_ERROR_USER_CANCELED, "Closed")
        assertNull(ShadowToast.getTextOfLatestToast())
        app.showPromptError(BiometricPrompt.BIOMETRIC_ERROR_LOCKOUT, "Too many attempts")
        assertEquals("Too many attempts", ShadowToast.getTextOfLatestToast())
    }

    // Android 10's biometric prompt cannot be relied on for the screen lock without a biometric.
    @Test
    @Config(sdk = [29], instrumentedPackages = [OWN_LOADER])
    fun onAndroid10TheScreenLockIsAskedForOnTheSystemsOwnScreen() {
        turnTheLockOn()
        val activity = open().get()

        val request = shadowOf(activity).nextStartedActivityForResult
        assertEquals(CONFIRM, request.intent.action)
        shadowOf(activity).receiveResult(request.intent, Activity.RESULT_CANCELED, null)
        idle()
        assertTrue(activity.lock().locked)
        assertNull(shadowOf(activity).nextStartedActivityForResult)

        rule.onNode(hasText(activity.getString(R.string.unlock))).performClick()
        idle()
        val again = shadowOf(activity).nextStartedActivityForResult
        assertEquals(CONFIRM, again.intent.action)
        shadowOf(activity).receiveResult(again.intent, Activity.RESULT_OK, null)
        idle()
        assertFalse(activity.lock().locked)
    }

    // The system may destroy the activity behind the screen lock: the answer must still open the app.
    @Test
    @Config(sdk = [29], instrumentedPackages = [OWN_LOADER])
    fun onAndroid10AnAnswerToADestroyedActivityStillUnlocks() {
        turnTheLockOn()
        val first = open()
        val request = shadowOf(first.get()).nextStartedActivityForResult
        assertEquals(CONFIRM, request.intent.action)
        val state = Bundle()
        first.pause().stop().saveInstanceState(state).destroy()

        val second = Robolectric.buildActivity(MainActivity::class.java).create(state)
        second.get().activityResultRegistry.dispatchResult(request.requestCode, Activity.RESULT_OK, null)
        second.start().resume().visible()
        idle()

        assertFalse(second.get().lock().locked)
        assertNull(shadowOf(second.get()).nextStartedActivityForResult)
    }
}
