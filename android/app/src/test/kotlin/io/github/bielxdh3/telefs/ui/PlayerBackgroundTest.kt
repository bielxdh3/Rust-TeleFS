package io.github.bielxdh3.telefs.ui

import android.media.MediaPlayer
import android.view.View
import android.view.ViewGroup
import android.widget.VideoView
import androidx.activity.ComponentActivity
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.performClick
import androidx.lifecycle.Lifecycle
import io.github.bielxdh3.telefs.AppLock
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.Tab
import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import org.robolectric.shadows.ShadowMediaPlayer
import org.robolectric.shadows.util.DataSource

/** Leaving the app destroys the video surface, so the player must remember where it was. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "w360dp-h640dp")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class PlayerBackgroundTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    private val model = AppModel()

    private fun video(view: View): VideoView? = view as? VideoView
        ?: (view as? ViewGroup)?.let { group -> (0 until group.childCount).firstNotNullOfOrNull { video(group.getChildAt(it)) } }

    @Test
    fun comingBackShowsPausedAtTheSamePlace() {
        val clip = File(rule.activity.cacheDir, "shared/one/clip.mp4").apply {
            parentFile!!.mkdirs()
            writeText("x")
        }
        model.qrScanned()
        model.openDrive(model.state.drives.first().id)
        var state by mutableStateOf(model.state)
        model.onChange = { state = it }
        rule.setContent { TeleFsTheme(false) { App(model, state, AppLock(false, { false }, { 0 }) {}) { _, _ -> {} } } }
        rule.runOnUiThread {
            model.select(Tab.Files)
            val file = model.state.entries.first { !it.isFolder }
            model.openFile(file.id)
            model.openWith()
            model.sharing(file) { clip }
        }
        rule.onNodeWithContentDescription("Play").performClick()
        // the position is polled while playing: hold the clock so the loop does not keep the test busy
        rule.mainClock.autoAdvance = false
        lateinit var player: VideoView
        rule.runOnUiThread {
            player = video(rule.activity.window.decorView)!!
            shadowOf(player).setDuration(60_000)
            player.seekTo(12_000)
        }

        rule.activityRule.scenario.moveToState(Lifecycle.State.CREATED)
        // the released player starts over
        rule.runOnUiThread { player.seekTo(0) }
        rule.activityRule.scenario.moveToState(Lifecycle.State.RESUMED)
        rule.mainClock.autoAdvance = true

        rule.onNodeWithContentDescription("Play").assertExists()
        rule.runOnUiThread {
            // the platform hands the listener a prepared player, which has a duration
            ShadowMediaPlayer.addMediaInfo(DataSource.toDataSource(clip.path), ShadowMediaPlayer.MediaInfo(60_000, 0))
            val prepared = MediaPlayer().apply {
                setDataSource(clip.path)
                prepare()
            }
            shadowOf(player).onPreparedListener.onPrepared(prepared)
            assertEquals(12_000, player.currentPosition)
        }
    }
}
