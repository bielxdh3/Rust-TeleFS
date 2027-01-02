package io.github.bielxdh3.telefs

import androidx.activity.ComponentActivity
import androidx.compose.material3.ColorScheme
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.mutableStateOf
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import io.github.bielxdh3.telefs.ui.ACCENTS
import io.github.bielxdh3.telefs.ui.AccentChoice
import io.github.bielxdh3.telefs.ui.LocalAccent
import io.github.bielxdh3.telefs.ui.TeleFsTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

private fun contrast(a: Color, b: Color): Float {
    val (low, high) = listOf(a.luminance(), b.luminance()).sorted()
    return (high + 0.05f) / (low + 0.05f)
}

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "en-rUS-w360dp-h640dp")
class AccentTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    @Test
    fun everyAccentIsItsOwnColourAndReadableInBothThemes() {
        val seen = mutableMapOf<Pair<String, Boolean>, ColorScheme>()
        rule.setContent {
            for (accent in ACCENTS) {
                for (dark in listOf(false, true)) {
                    TeleFsTheme(dark, accent.first) { seen[accent.first to dark] = MaterialTheme.colorScheme }
                }
            }
        }
        rule.waitForIdle()

        assertEquals(4, seen.filterKeys { !it.second }.values.map { it.primary }.toSet().size)
        for (colors in seen.values) {
            assertTrue(contrast(colors.primary, colors.onPrimary) >= 4.5f)
            assertTrue(contrast(colors.primary, colors.background) >= 4.5f)
            assertTrue(contrast(colors.primaryContainer, colors.onPrimaryContainer) >= 4.5f)
        }
    }

    @Test
    fun choosingAnAccentKeepsIt() {
        val accent = mutableStateOf("")
        rule.setContent {
            CompositionLocalProvider(LocalAccent provides accent) {
                TeleFsTheme(false, accent.value) { AccentChoice() }
            }
        }

        rule.onNodeWithText("Green").performClick()
        rule.waitForIdle()

        assertEquals("green", accent.value)
        val prefs = rule.activity.getSharedPreferences(MainActivity.PREFS, 0)
        assertEquals("green", prefs.getString("accent", null))
    }
}
