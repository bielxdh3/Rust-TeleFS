package io.github.bielxdh3.telefs

import androidx.activity.ComponentActivity
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import io.github.bielxdh3.telefs.ui.LockDelayChoice
import io.github.bielxdh3.telefs.ui.TeleFsTheme
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

private const val MINUTE = 60_000L

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "en-rUS-w360dp-h640dp")
class LockDelayTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    private var time = 0L
    private var saved = 0L

    private fun lock(on: Boolean = true, delay: Long = LOCK_AFTER_MS) =
        AppLock(on, { true }, { time }, delay, { saved = it }) {}.also { it.unlocked() }

    private fun AppLock.away(ms: Long): Boolean {
        stopped()
        time += ms
        started()
        return locked
    }

    @Test
    fun theChosenDelayIsTheOneThatLocks() {
        val lock = lock()
        lock.chooseDelay(5 * MINUTE)

        assertEquals(5 * MINUTE, saved)
        assertEquals(false, lock.away(5 * MINUTE - 1))
        assertEquals(true, lock.away(5 * MINUTE))
    }

    @Test
    fun theDelayStaysBetweenThirtySecondsAndThirtyMinutes() {
        assertEquals(30_000L, lock(delay = 0).delay)
        assertEquals(30 * MINUTE, lock(delay = 90 * MINUTE).delay)
    }

    @Test
    fun theDelayIsChosenOnlyWithTheLockOn() {
        val lock = lock(on = false)
        rule.setContent { TeleFsTheme(false) { LockDelayChoice(lock) } }
        rule.onNodeWithText("5 minutes").assertDoesNotExist()

        rule.runOnIdle { lock.set(true) }
        rule.onNodeWithText("5 minutes").performClick()

        assertEquals(5 * MINUTE, lock.delay)
    }
}
