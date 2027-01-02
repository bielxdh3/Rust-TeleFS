package io.github.bielxdh3.telefs.ui

import android.content.Context
import android.graphics.Bitmap
import androidx.activity.ComponentActivity
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.hasScrollToIndexAction
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.pinch
import androidx.compose.ui.geometry.Offset
import io.github.bielxdh3.telefs.AppLock
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.FakeRepository
import io.github.bielxdh3.telefs.MainActivity
import io.github.bielxdh3.telefs.Repository
import io.github.bielxdh3.telefs.Tab
import java.io.ByteArrayOutputStream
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
class ThumbnailsAndPinchTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    private val png = ByteArrayOutputStream().also {
        Bitmap.createBitmap(8, 8, Bitmap.Config.ARGB_8888).compress(Bitmap.CompressFormat.PNG, 100, it)
    }.toByteArray()

    private fun show(model: AppModel) {
        model.qrScanned()
        model.openDrive(model.state.drives.first().id)
        model.select(Tab.Gallery)
        var state by mutableStateOf(model.state)
        model.onChange = { state = it }
        rule.setContent { TeleFsTheme(false) { App(model, state, AppLock(false, { false }, { 0 }) {}) { _, _ -> {} } } }
    }

    @Test
    fun aRealPhotoShowsItsOwnPicture() {
        val real = object : Repository by FakeRepository() {
            override val demo = false
            override suspend fun thumbnail(id: Int) = png
        }
        show(AppModel(real))
        rule.waitUntil(5_000) { rule.onAllNodesWithTag("thumbnail", true).fetchSemanticsNodes().isNotEmpty() }
    }

    @Test
    fun spreadingTwoFingersMakesTheTilesLarger() {
        show(AppModel())
        rule.onNode(hasScrollToIndexAction()).performTouchInput {
            pinch(center - Offset(20f, 0f), center - Offset(150f, 0f), center + Offset(20f, 0f), center + Offset(150f, 0f))
        }
        rule.waitForIdle()
        val prefs = rule.activity.getSharedPreferences(MainActivity.PREFS, Context.MODE_PRIVATE)
        assertEquals(2, prefs.getInt("tile", 1))
    }
}
