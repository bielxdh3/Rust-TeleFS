package io.github.bielxdh3.telefs

import android.content.Context
import androidx.activity.ComponentActivity
import androidx.compose.foundation.layout.Column
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertIsOff
import androidx.compose.ui.test.assertTextContains
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performImeAction
import androidx.compose.ui.test.performTextReplacement
import io.github.bielxdh3.telefs.ui.SpeedLimits
import io.github.bielxdh3.telefs.ui.TeleFsTheme
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "en-rUS-w360dp-h640dp")
class SpeedLimitTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    private var applied = 0

    private val prefs by lazy { rule.activity.getSharedPreferences("speed-test", Context.MODE_PRIVATE) }

    private fun show() {
        val shown = prefs
        rule.setContent { TeleFsTheme(false) { Column { SpeedLimits(shown) { applied++ } } } }
    }

    @Test
    fun noLimitUntilSwitchedOn() {
        prefs.edit().putString(rateKey(LIMIT_UPLOAD), "2").commit()
        assertEquals(0L, speedLimit(prefs, LIMIT_UPLOAD))

        prefs.edit().putBoolean(LIMIT_UPLOAD, true).commit()
        assertEquals(2_000_000L, speedLimit(prefs, LIMIT_UPLOAD))
        assertEquals(0L, speedLimit(prefs, LIMIT_DOWNLOAD))
    }

    @Test
    fun aCommaIsADecimalPoint() {
        prefs.edit().putBoolean(LIMIT_DOWNLOAD, true).putString(rateKey(LIMIT_DOWNLOAD), "0,5").commit()

        assertEquals(500_000L, speedLimit(prefs, LIMIT_DOWNLOAD))
    }

    @Test
    fun theUnitShowsWhileTheLimitIsOffAndTheSwitchAppliesAtOnce() {
        show()

        rule.onNodeWithText("Upload (MB/s)").assertIsNotEnabled()
        rule.onNodeWithText("Download (MB/s)").assertIsNotEnabled()
        rule.onNodeWithText("Limit upload").assertIsOff().performClick()

        rule.onNodeWithText("Upload (MB/s)").assertIsEnabled()
        rule.waitForIdle()
        assertEquals(1, applied)
        assertEquals(1_000_000L, speedLimit(prefs, LIMIT_UPLOAD))
    }

    @Test
    fun aNumberThatIsNotTakenDoesNotStayOnScreen() {
        prefs.edit().putBoolean(LIMIT_UPLOAD, true).commit()
        show()
        val field = rule.onNodeWithText("Upload (MB/s)")

        field.performTextReplacement("0.01")
        field.performImeAction()
        rule.waitForIdle()

        field.assertTextContains("1")
    }

    @Test
    fun aTypedNumberAppliesWhenDoneAndNeverBelowATenth() {
        prefs.edit().putBoolean(LIMIT_UPLOAD, true).commit()
        show()
        val field = rule.onNodeWithText("Upload (MB/s)")

        field.performTextReplacement("2.5")
        field.performImeAction()
        rule.waitForIdle()
        assertEquals(2_500_000L, speedLimit(prefs, LIMIT_UPLOAD))
        assertEquals(1, applied)

        field.performTextReplacement("0.01")
        field.performImeAction()
        rule.waitForIdle()
        assertEquals(2_500_000L, speedLimit(prefs, LIMIT_UPLOAD))
        assertEquals(1, applied)
    }
}
