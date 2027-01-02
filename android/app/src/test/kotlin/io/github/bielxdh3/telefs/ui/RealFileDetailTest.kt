package io.github.bielxdh3.telefs.ui

import androidx.activity.ComponentActivity
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.AppState
import io.github.bielxdh3.telefs.Entry
import io.github.bielxdh3.telefs.Screen
import java.time.LocalDate
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** A real photo's details hold nothing made up. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "en-rUS-w360dp-h640dp")
class RealFileDetailTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    @Test
    fun noThumbnailIsInventedForARealPhotoInTheList() {
        val photo = Entry(5, "a.jpg", null, false, 10, LocalDate.of(2026, 1, 2), false)
        val state = AppState(screen = Screen.Main, entries = listOf(photo))
        rule.setContent { TeleFsTheme(false) { FilesScreen(AppModel(), state) } }

        rule.onNodeWithTag("sample picture", useUnmergedTree = true).assertDoesNotExist()
    }

    @Test
    fun noDimensionsAreInventedForARealPhoto() {
        val photo = Entry(5, "a.jpg", null, false, 10, LocalDate.of(2026, 1, 2), false)
        val state = AppState(screen = Screen.Main, entries = listOf(photo), fileId = 5)
        rule.setContent { TeleFsTheme(false) { FileScreen(AppModel(), state) } }

        rule.onNodeWithText("4000 × 3000").assertDoesNotExist()
        rule.onNodeWithText("Dimensions").assertDoesNotExist()
    }
}
