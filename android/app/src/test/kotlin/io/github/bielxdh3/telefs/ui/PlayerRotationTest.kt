package io.github.bielxdh3.telefs.ui

import android.media.MediaPlayer
import android.view.View
import android.view.ViewGroup
import android.widget.VideoView
import androidx.activity.ComponentActivity
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.hasProgressBarRangeInfo
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.performSemanticsAction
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

/** Turning the phone recreates the screen: the player must come back where it was. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "w360dp-h640dp")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class PlayerRotationTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    private val model = AppModel()

    private fun video(view: View): VideoView? = view as? VideoView
        ?: (view as? ViewGroup)?.let { group -> (0 until group.childCount).firstNotNullOfOrNull { video(group.getChildAt(it)) } }

    private fun prepare(clip: File): VideoView {
        lateinit var player: VideoView
        rule.runOnUiThread {
            player = video(rule.activity.window.decorView)!!
            ShadowMediaPlayer.addMediaInfo(DataSource.toDataSource(clip.path), ShadowMediaPlayer.MediaInfo(60_000, 0))
            val prepared = MediaPlayer().apply {
                setDataSource(clip.path)
                prepare()
            }
            shadowOf(player).onPreparedListener.onPrepared(prepared)
        }
        rule.waitForIdle()
        return player
    }

    @Test
    fun turningThePhoneKeepsThePlaceInTheVideo() {
        val clip = File(rule.activity.cacheDir, "shared/one/clip.mp4").apply {
            parentFile!!.mkdirs()
            writeText("x")
        }
        model.qrScanned()
        model.openDrive(model.state.drives.first().id)
        var state by mutableStateOf(model.state)
        model.onChange = { state = it }
        val screen = StateRestorationTester(rule)
        screen.setContent { TeleFsTheme(false) { App(model, state, AppLock(false, { false }, { 0 }) {}) { _, _ -> {} } } }
        rule.runOnUiThread {
            model.select(Tab.Files)
            val file = model.state.entries.first { !it.isFolder }
            model.openFile(file.id)
            model.openWith()
            model.sharing(file) { clip }
        }
        rule.waitForIdle()
        prepare(clip)
        rule.onNode(hasProgressBarRangeInfo(ProgressBarRangeInfo(0f, 0f..60_000f)))
            .performSemanticsAction(SemanticsActions.SetProgress) { it(12_000f) }

        screen.emulateSavedInstanceStateRestore()

        assertEquals(12_000, prepare(clip).currentPosition)
    }
}
