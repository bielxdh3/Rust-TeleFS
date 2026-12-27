package io.github.bielxdh3.telefs

import androidx.activity.ComponentActivity
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import io.github.bielxdh3.telefs.ui.TeleFsTheme
import io.github.bielxdh3.telefs.ui.UploadsScreen
import io.github.bielxdh3.telefs.upload.FakeUploadExecutor
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

private class Choice(override var resumeOnAdd: Boolean = false) : SendStore {
    override fun load() = emptyList<SavedSend>()

    override fun save(all: List<SavedSend>) = Unit

    override fun open(source: String) = 0
}

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "en-rUS-w360dp-h640dp")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class PauseTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    private val choice = Choice()
    private val model = AppModel(executor = FakeUploadExecutor { }, sends = choice)

    private fun add(name: String) {
        model.addFiles { listOf(PickedFile(name, 100L * 1024 * 1024)) }
    }

    private fun status(name: String) = model.state.uploads.single { it.name == name }.status

    private fun pausedAndAnother() {
        model.qrScanned()
        model.openDrive(model.state.drives.first().id)
        add("first.mp4")
        model.togglePause(model.state.uploads.single().id)
        add("second.mp4")
    }

    @Test
    fun addingFilesLeavesAPausedUploadPaused() {
        pausedAndAnother()

        assertEquals(UploadStatus.Paused, status("first.mp4"))
        assertEquals("second.mp4", model.state.current?.name)
    }

    @Test
    fun whenAskedAddingFilesResumesPausedUploads() {
        model.setResumeOnAdd(true)
        pausedAndAnother()

        assertEquals(true, choice.resumeOnAdd)
        assertEquals(UploadStatus.Queued, status("first.mp4"))
    }

    @Test
    fun aWaitingUploadCanBePausedFromItsRow() {
        model.qrScanned()
        model.openDrive(model.state.drives.first().id)
        add("first.mp4")
        add("second.mp4")
        var state by mutableStateOf(model.state)
        model.onChange = { state = it }
        rule.setContent { TeleFsTheme(false) { UploadsScreen(model, state) } }

        rule.onNodeWithContentDescription("Pause: second.mp4").performScrollTo().performClick()
        rule.waitForIdle()

        assertEquals(UploadStatus.Paused, status("second.mp4"))
    }
}
