package io.github.bielxdh3.telefs

import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.lifecycle.ViewModelProvider
import io.github.bielxdh3.telefs.upload.UploadHost
import java.io.File
import java.time.Duration
import kotlinx.coroutines.Dispatchers
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.rules.ExternalResource
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config
import org.robolectric.shadows.ShadowSystemClock

/** The sleep timer counts the time the phone spent asleep. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class SleepAsleepTest {
    @get:Rule(order = 0)
    val copies = object : ExternalResource() {
        override fun before() {
            UploadHost.io = Dispatchers.Main
        }

        override fun after() {
            UploadHost.io = Dispatchers.IO
        }
    }

    @get:Rule(order = 1)
    val rule = createAndroidComposeRule<MainActivity>()

    @Test
    fun aTimerThatRanOutWhileThePhoneSleptIsSpent() {
        val model = ViewModelProvider(rule.activity)[AppViewModel::class.java].model
        val song = File(RuntimeEnvironment.getApplication().cacheDir, "shared/one/song.mp3")
        song.parentFile!!.mkdirs()
        song.writeText("x")
        rule.runOnUiThread {
            model.qrScanned()
            model.openDrive(model.state.drives.first().id)
            model.onShare = { model.sharing(it) { song } }
            model.select(Tab.Files)
            model.openFile(model.state.entries.first { !it.isFolder }.id)
            model.openWith()
        }
        rule.waitForIdle()
        rule.runOnUiThread {
            model.setPlaying(true)
            model.setSleep(Sleep.In15)
            ShadowSystemClock.simulateDeepSleep(Duration.ofMinutes(16))
            model.tick()
            assertEquals(Sleep.Off, model.state.playback!!.queue.sleep)
            assertEquals(false, model.state.playback!!.playing)
        }
    }
}
