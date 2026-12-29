package io.github.bielxdh3.telefs.ui

import android.app.Activity
import android.content.Intent
import android.net.Uri
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertIsOff
import androidx.compose.ui.test.assertIsOn
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isToggleable
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import io.github.bielxdh3.telefs.AppLock
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.LOCK_AFTER_MS
import io.github.bielxdh3.telefs.PickedProvider
import io.github.bielxdh3.telefs.R
import io.github.bielxdh3.telefs.Tab
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "w360dp-h640dp")
class LockTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    private val model = AppModel()
    private val prompts = mutableListOf<(Boolean) -> Unit>()
    private var screenLock = true
    private var time = 0L

    private fun show(enabled: Boolean): AppLock {
        model.qrScanned()
        model.openDrive(model.state.drives.first().id)
        val lock = AppLock(enabled, { screenLock }, { time }) {}
        var state by mutableStateOf(model.state)
        model.onChange = { state = it }
        rule.setContent { App(model, state, lock) { _, done -> prompts += done; {} } }
        return lock
    }

    // Opening a drive lands on Home, so the tab is picked afterwards.
    private fun openSettings() = rule.runOnUiThread { model.select(Tab.Settings) }

    private fun text(id: Int) = rule.activity.getString(id)

    private fun nodes(text: String) = rule.onAllNodes(hasText(text)).fetchSemanticsNodes().size

    private val switch get() = rule.onNode(isToggleable() and hasText(text(R.string.app_lock)))

    @Test
    fun aLockedAppShowsNoContentUntilTheOwnerIsConfirmed() {
        show(true)
        rule.waitForIdle()
        assertEquals(0, nodes("Contrato aluguel.pdf"))
        assertEquals(0, nodes(text(R.string.tab_settings)))
        assertEquals(1, prompts.size)
        assertFalse(rule.activity.onBackPressedDispatcher.hasEnabledCallbacks())

        rule.runOnUiThread { prompts.last()(false) }
        rule.onNode(hasText(text(R.string.unlock))).performClick()
        rule.waitForIdle()
        assertEquals(2, prompts.size)
        rule.runOnUiThread { prompts.last()(true) }
        rule.waitForIdle()
        assertEquals(1, nodes(text(R.string.tab_settings)))
    }

    // The system picker is another screen: a slow choice locks the app before the answer arrives.
    @Test
    fun filesPickedWhileTheAppLockedAreQueuedOnceUnlocked() {
        Robolectric.buildContentProvider(PickedProvider::class.java).create("picked")
        val lock = show(true)
        rule.runOnUiThread { prompts.last()(true) }
        rule.runOnUiThread { model.select(Tab.Files) }
        rule.waitForIdle()
        rule.onNode(hasText(text(R.string.upload))).performClick()
        rule.waitForIdle()
        val request = shadowOf(rule.activity).nextStartedActivityForResult
        rule.runOnUiThread {
            lock.stopped()
            time += LOCK_AFTER_MS
            lock.started()
        }
        rule.waitForIdle()
        assertTrue(lock.locked)
        val data = Intent().setData(Uri.parse("content://picked/1"))
        rule.runOnUiThread { shadowOf(rule.activity).receiveResult(request.intent, Activity.RESULT_OK, data) }
        rule.waitForIdle()
        rule.runOnUiThread { prompts.last()(true) }
        rule.waitForIdle()
        assertEquals(listOf("Viagem.mp4"), model.state.uploads.map { it.name })
    }

    @Test
    fun theSwitchStartsOffAndAsksBeforeItChanges() {
        val lock = show(false)
        openSettings()
        switch.performScrollTo().assertIsOff().performClick()
        rule.runOnUiThread { prompts.last()(false) }
        switch.assertIsOff().performClick()
        rule.runOnUiThread { prompts.last()(true) }
        switch.assertIsOn()
        assertFalse(lock.locked)
        switch.performClick()
        assertTrue(lock.enabled)
        rule.runOnUiThread { prompts.last()(true) }
        switch.assertIsOff()
    }

    @Test
    fun withoutAScreenLockTheSwitchSaysWhatIsMissing() {
        screenLock = false
        show(false)
        openSettings()
        switch.performScrollTo().assertIsNotEnabled()
        assertEquals(1, rule.onAllNodes(hasText(text(R.string.app_lock_needs_screen_lock), substring = true)).fetchSemanticsNodes().size)
    }

    @Test
    fun theLockSwitchCarriesNoFixedExplanation() {
        show(false)
        openSettings()
        switch.performScrollTo()
        assertEquals(0, rule.onAllNodes(hasText("Ask for the fingerprint", substring = true)).fetchSemanticsNodes().size)
    }

    // Where the lock also blocks screenshots, that is said when it is switched on, not before.
    @Test
    @Config(sdk = [29])
    fun onAnOlderPhoneScreenshotsAreWarnedOfOnlyWhenTurningTheLockOn() {
        val lock = show(false)
        openSettings()
        val warning = text(R.string.app_lock_screenshots)
        fun warnings() = rule.onAllNodes(hasText(warning, substring = true)).fetchSemanticsNodes().size
        switch.performScrollTo()
        assertEquals(0, warnings())

        switch.performClick()
        rule.waitForIdle()
        assertEquals(1, warnings())
        assertEquals(0, prompts.size)

        rule.onNode(hasText(text(R.string.backup_move_confirm))).performClick()
        rule.waitForIdle()
        assertEquals(1, prompts.size)
        assertEquals(0, warnings())
        rule.runOnUiThread { prompts.last()(true) }
        rule.waitForIdle()
        assertTrue(lock.enabled)
    }

    // Before Android 13 the only way to keep the app out of the recent apps picture is a secure window.
    @Test
    @Config(sdk = [29])
    fun onAnOlderPhoneTheLockKeepsTheWindowOutOfRecents() {
        val lock = show(false)
        fun secure() = rule.activity.window.attributes.flags and WindowManager.LayoutParams.FLAG_SECURE != 0
        rule.waitForIdle()
        assertFalse(secure())
        rule.runOnUiThread { lock.set(true) }
        rule.waitForIdle()
        assertTrue(secure())
        rule.runOnUiThread { lock.set(false) }
        rule.waitForIdle()
        assertFalse(secure())
    }
}
