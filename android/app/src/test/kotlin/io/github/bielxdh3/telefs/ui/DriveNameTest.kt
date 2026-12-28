package io.github.bielxdh3.telefs.ui

import androidx.activity.ComponentActivity
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextReplacement
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.FakeRepository
import io.github.bielxdh3.telefs.R
import io.github.bielxdh3.telefs.Repository
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import uniffi.telefs_android_bridge.FoundDrive

/** A new drive is named by the person who makes it. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "w360dp-h640dp")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class DriveNameTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    // With a drive to find in the account, the screen offers that and not a new one.
    private val model = AppModel(
        object : Repository by FakeRepository(drives = emptyList()) {
            override fun discover() = emptyList<FoundDrive>()
        },
    )

    private fun text(id: Int) = rule.activity.getString(id)

    @Test
    fun theNewDriveHasTheTypedName() {
        model.qrScanned()
        var state by mutableStateOf(model.state)
        model.onChange = { state = it }
        rule.setContent { TeleFsTheme(false) { DrivesScreen(model, state) } }
        rule.onNodeWithText(text(R.string.drive_create)).performClick()
        rule.onNode(hasSetTextAction()).performTextReplacement("Trabalho")
        rule.onNodeWithText(text(R.string.create)).performClick()
        assertEquals(listOf("Trabalho"), model.state.drives.map { it.name })
    }
}
