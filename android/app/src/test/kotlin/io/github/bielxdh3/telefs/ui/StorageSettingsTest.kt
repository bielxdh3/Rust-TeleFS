package io.github.bielxdh3.telefs.ui

import android.content.Context
import androidx.activity.ComponentActivity
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsOff
import androidx.compose.ui.test.assertIsOn
import androidx.compose.ui.test.assertTextContains
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isToggleable
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performImeAction
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTextReplacement
import io.github.bielxdh3.telefs.AppLock
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.FakeRepository
import io.github.bielxdh3.telefs.MainActivity
import io.github.bielxdh3.telefs.Repository
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** "Check after sending" and the read cache: each applies as soon as it is changed. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "en-rUS-w360dp-h640dp")
class StorageSettingsTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    private val applied = mutableListOf<String>()

    private val real = object : Repository by FakeRepository() {
        override val demo = false
        override val openDrive = "drive"

        override fun setVerifyUploads(on: Boolean) {
            applied += "check $on"
        }

        override fun setReadCacheLimit(bytes: Long) {
            applied += "cache ${bytes shr 30}"
        }

        override fun clearReadCache() {
            applied += "clear"
        }
    }

    private val prefs get() = rule.activity.getSharedPreferences(MainActivity.PREFS, Context.MODE_PRIVATE)

    private fun settings() {
        val model = AppModel(real)
        var state by mutableStateOf(model.state)
        model.onChange = { state = it }
        val lock = AppLock(false, { false }, { 0 }) {}
        rule.setContent { TeleFsTheme(false) { SettingsScreen(model, state, "", {}, lock) { _, _ -> {} } } }
    }

    private fun openAdvanced() {
        rule.onNodeWithText("Advanced").performScrollTo().performClick()
    }

    @Test
    fun checkingAfterSendingStartsOnAndAppliesAtOnce() {
        settings()
        val check = rule.onNode(isToggleable() and hasText("Check after sending"))
        check.performScrollTo().assertIsOn()

        check.performClick()

        check.assertIsOff()
        assertEquals(listOf("check false"), applied)
        assertEquals(false, prefs.getBoolean(MainActivity.VERIFY_UPLOADS, true))
    }

    @Test
    fun theCacheSizeStartsAtTwoGigabytesAndAppliesWhenEditingEnds() {
        settings()
        openAdvanced()
        val size = rule.onNode(hasSetTextAction() and hasText("Cache for opening files (on disk)"))
        size.performScrollTo().assertTextContains("2")
        size.assertTextContains("GB")

        size.performTextReplacement("1")
        size.performTextReplacement("10")
        // Nothing is applied while the person is still typing.
        assertEquals(emptyList<String>(), applied)
        size.performTextReplacement("5")
        size.performImeAction()
        rule.waitForIdle()

        assertEquals(listOf("cache 5"), applied)
        assertEquals(5, prefs.getInt(MainActivity.CACHE_GB, 2))
        // Nothing is applied while the field is empty.
        size.performTextReplacement("")
        size.performImeAction()
        rule.waitForIdle()
        assertEquals(listOf("cache 5"), applied)
    }

    @Test
    fun aTypedCacheSizeAppliesWhenTheScreenIsLeft() {
        val model = AppModel(real)
        var state by mutableStateOf(model.state)
        model.onChange = { state = it }
        val lock = AppLock(false, { false }, { 0 }) {}
        var shown by mutableStateOf(true)
        rule.setContent { TeleFsTheme(false) { if (shown) SettingsScreen(model, state, "", {}, lock) { _, _ -> {} } } }
        openAdvanced()
        rule.onNode(hasSetTextAction() and hasText("Cache for opening files (on disk)"))
            .performScrollTo().performTextReplacement("7")

        shown = false
        rule.waitForIdle()

        assertEquals(listOf("cache 7"), applied)
    }

    @Test
    fun theCacheCanBeCleared() {
        settings()
        openAdvanced()

        rule.onNodeWithText("Clear cache").performScrollTo().performClick()

        assertEquals(listOf("clear"), applied)
    }
}
