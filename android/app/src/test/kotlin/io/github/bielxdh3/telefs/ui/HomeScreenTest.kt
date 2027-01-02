package io.github.bielxdh3.telefs.ui

import androidx.activity.ComponentActivity
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import io.github.bielxdh3.telefs.AppLock
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.R
import io.github.bielxdh3.telefs.favorites
import io.github.bielxdh3.telefs.Tab
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "w360dp-h640dp")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class HomeScreenTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    private val model = AppModel()

    private fun text(id: Int) = rule.activity.getString(id)

    @Test
    fun theHomeTabShowsTheUseAndAStarredFolder() {
        model.qrScanned()
        model.openDrive(model.state.drives.first().id)
        var state by mutableStateOf(model.state)
        model.onChange = { state = it }
        rule.setContent { TeleFsTheme(false) { App(model, state, AppLock(false, { false }, { 0 }) {}) { _, _ -> {} } } }
        val folder = model.state.entries.first { it.name == "Documentos" }.id
        model.select(Tab.Files)
        model.open(folder)
        rule.onNodeWithContentDescription(text(R.string.star_add)).performClick()
        assertEquals(listOf(folder), model.state.favorites().map { it.id })
        rule.onNodeWithText(text(R.string.tab_home)).performClick()
        rule.onNodeWithText(text(R.string.favorites)).assertExists()
        rule.onNodeWithText("Documentos").assertExists()
    }
}
