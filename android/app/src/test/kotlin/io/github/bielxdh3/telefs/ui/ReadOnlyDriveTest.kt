package io.github.bielxdh3.telefs.ui

import androidx.activity.ComponentActivity
import androidx.compose.ui.test.junit4.createAndroidComposeRule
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

/** A drive that only reads offers no way to send: the tap would do nothing. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "en-rUS-w360dp-h640dp")
class ReadOnlyDriveTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    private fun show(readOnly: Boolean) {
        val file = Entry(5, "a.jpg", null, false, 10, LocalDate.of(2026, 1, 2), false)
        val state = AppState(screen = Screen.Main, entries = listOf(file), readOnly = readOnly)
        rule.setContent { TeleFsTheme(false) { FilesScreen(AppModel(), state) } }
    }

    @Test
    fun aReadOnlyDriveHasNoUploadButton() {
        show(readOnly = true)

        rule.onNodeWithText("Upload").assertDoesNotExist()
    }

    @Test
    fun aWritableDriveHasIt() {
        show(readOnly = false)

        rule.onNodeWithText("Upload").assertExists()
    }
}
