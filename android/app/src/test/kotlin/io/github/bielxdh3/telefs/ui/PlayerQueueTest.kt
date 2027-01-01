package io.github.bielxdh3.telefs.ui

import android.media.MediaPlayer
import android.view.View
import android.view.ViewGroup
import android.widget.VideoView
import androidx.activity.ComponentActivity
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.test.assertHeightIsAtLeast
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertWidthIsAtLeast
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import io.github.bielxdh3.telefs.AppLock
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.Entry
import io.github.bielxdh3.telefs.FakeRepository
import io.github.bielxdh3.telefs.Repository
import io.github.bielxdh3.telefs.Tab
import java.io.File
import java.io.IOException
import java.time.LocalDate
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

private fun file(id: Int, name: String, daysAgo: Long, parent: Int? = null) =
    Entry(id, name, parent, false, 10, LocalDate.of(2026, 12, 24).minusDays(daysAgo), false)

/** The player's queue on screen: what comes next, what is fetched, and what the controls say. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "w360dp-h640dp")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class PlayerQueueTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    private val repository = object : Repository by FakeRepository() {
        // Newest first on screen: m, b, z; by name: b, m, z. The video, the document and the file in a folder are not theirs.
        override val entries = listOf(
            file(1, "z.ogg", 3),
            file(2, "m.mp3", 1),
            file(3, "v.mp4", 1),
            file(4, "doc.pdf", 1),
            file(5, "b.mp3", 2),
            Entry(6, "Other", null, true, 0, LocalDate.of(2026, 12, 1), false),
            file(7, "x.mp3", 1, parent = 6),
        )
    }

    private var now = 0L
    private val model = AppModel(repository = repository, uptime = { now })
    private val fetched = mutableListOf<String>()
    private val broken = mutableSetOf<String>()
    private var held: CompletableDeferred<Unit>? = null

    private fun copy(entry: Entry) = File(rule.activity.cacheDir, "shared/${fetched.size}/${entry.name}").apply {
        parentFile!!.mkdirs()
        writeText("x")
    }

    private var restore: StateRestorationTester? = null

    private fun open(name: String = "m.mp3", byName: Boolean = false, fontScale: Float = 1f) {
        model.onShare = { entry ->
            fetched += entry.name
            val wait = held
            model.sharing(entry) {
                wait?.await()
                if (entry.name in broken) throw IOException("no")
                copy(entry)
            }
        }
        model.qrScanned()
        model.openDrive(model.state.drives.first().id)
        var state by mutableStateOf(model.state)
        model.onChange = { state = it }
        val screen = StateRestorationTester(rule).also { restore = it }
        screen.setContent {
            CompositionLocalProvider(LocalDensity provides Density(LocalDensity.current.density, fontScale)) {
                TeleFsTheme(false) { App(model, state, AppLock(false, { false }, { 0 }) {}) { _, _ -> {} } }
            }
        }
        // The position is polled while playing: the clock is moved by hand.
        rule.mainClock.autoAdvance = false
        rule.runOnUiThread {
            model.select(Tab.Files)
            if (byName) model.toggleSort()
            model.openFile(model.state.entries.first { it.name == name }.id)
            model.openWith()
        }
        settle()
    }

    private fun settle() {
        rule.mainClock.advanceTimeBy(1_000)
        rule.waitForIdle()
    }

    private fun tap(description: String) {
        rule.onNodeWithContentDescription(description).performClick()
        settle()
    }

    private fun tapText(text: String) {
        rule.onNodeWithText(text).performClick()
        settle()
    }

    private fun video(view: View): VideoView? = view as? VideoView
        ?: (view as? ViewGroup)?.let { group -> (0 until group.childCount).firstNotNullOfOrNull { video(group.getChildAt(it)) } }

    private fun finish() {
        rule.runOnUiThread {
            val player = video(rule.activity.window.decorView)!!
            shadowOf(player).onCompletionListener.onCompletion(MediaPlayer())
        }
        settle()
    }

    private fun shows(name: String) = rule.onNodeWithText(name).assertIsDisplayed()

    private fun playing() = rule.onNodeWithContentDescription("Pause").assertExists()

    private fun paused() = rule.onNodeWithContentDescription("Play").assertExists()

    @Test
    fun atTheEndOfAFileTheNextOfItsKindInTheFolderIsFetchedAndPlays() {
        open()
        assertEquals(listOf("m.mp3"), fetched)
        tap("Play")

        finish()
        shows("b.mp3")
        playing()

        finish()
        shows("z.ogg")

        finish()
        shows("z.ogg")
        paused()
        assertEquals(listOf("m.mp3", "b.mp3", "z.ogg"), fetched)
        rule.onNodeWithContentDescription("Next").assertIsNotEnabled()
    }

    @Test
    fun theOrderIsTheOneOnScreen() {
        open("z.ogg", byName = true)

        tap("Previous")

        shows("m.mp3")
    }

    @Test
    fun aVideoHasNoSongsInItsQueue() {
        open("v.mp4")

        rule.onNodeWithContentDescription("Previous").assertIsNotEnabled()
        rule.onNodeWithContentDescription("Next").assertIsNotEnabled()
    }

    @Test
    fun theNextFileStaysInTheAppEvenWithAnotherPlayerOnThePhone() {
        open()
        model.hasDefaultApp = { true }
        var handedOut = 0
        model.onShareReady = { handedOut++ }

        tap("Next")

        shows("b.mp3")
        playing()
        assertEquals(0, handedOut)
    }

    @Test
    fun aFileBeingFetchedSaysItIsLoading() {
        open()
        val wait = CompletableDeferred<Unit>()
        held = wait

        tap("Next")
        shows("Loading b.mp3…")

        rule.runOnUiThread { wait.complete(Unit) }
        settle()
        shows("b.mp3")
        playing()
    }

    @Test
    fun aFileThatCannotBeOpenedIsSaidAndNotPassedByItself() {
        broken += listOf("b.mp3", "z.ogg")
        open()
        tap("Play")

        finish()

        shows("Could not open b.mp3")
        repeat(5) { settle() }
        assertEquals(listOf("m.mp3", "b.mp3"), fetched)

        tap("Next")
        shows("Could not open z.ogg")
        assertEquals(listOf("m.mp3", "b.mp3", "z.ogg"), fetched)
    }

    @Test
    fun goingBackDropsTheFileStillBeingFetched() {
        open()
        val wait = CompletableDeferred<Unit>()
        held = wait
        tap("Next")

        rule.runOnUiThread { model.back() }
        rule.runOnUiThread { wait.complete(Unit) }
        settle()

        assertEquals(null, model.state.viewer)
    }

    @Test
    fun leavingTheAppWhileTheNextFileLoadsDoesNotStartIt() {
        open()
        val wait = CompletableDeferred<Unit>()
        held = wait
        tap("Next")

        rule.activityRule.scenario.moveToState(Lifecycle.State.CREATED)
        rule.runOnUiThread { wait.complete(Unit) }
        rule.activityRule.scenario.moveToState(Lifecycle.State.RESUMED)
        settle()

        paused()
    }

    @Test
    fun repeatOneReplaysWithoutFetchingAgain() {
        open()
        tap("Repeat: off")
        tap("Repeat: all")
        rule.onNodeWithContentDescription("Repeat: one file").assertExists()
        tap("Play")

        finish()

        playing()
        assertEquals(listOf("m.mp3"), fetched)
    }

    @Test
    fun theSleepTimerPausesWhenItsTimeComes() {
        open()
        tap("Play")
        tap("Sleep timer: Off")
        tapText("15 minutes")

        now = 15 * 60_000L
        settle()

        paused()
        rule.onNodeWithContentDescription("Sleep timer: Off").assertExists()
    }

    @Test
    fun theSleepTimerAtTheEndOfTheFileFetchesNothingMore() {
        open()
        tap("Play")
        tap("Sleep timer: Off")
        tapText("End of this file")

        finish()

        paused()
        assertEquals(listOf("m.mp3"), fetched)
    }

    @Test
    fun turningThePhoneKeepsTheQueueTheModesAndTheTimer() {
        open()
        tap("Next")
        tap("Shuffle")
        tap("Repeat: off")
        tap("Sleep timer: Off")
        tapText("30 minutes")
        // A playing file is polled for its place, and the clock would never come to rest.
        tap("Pause")

        // With the clock held, the screen is never taken down: the restore would do nothing.
        rule.mainClock.autoAdvance = true
        restore!!.emulateSavedInstanceStateRestore()
        rule.mainClock.autoAdvance = false
        settle()

        shows("b.mp3")
        rule.onNodeWithContentDescription("Repeat: all").assertExists()
        rule.onNodeWithContentDescription("Sleep timer: 30 minutes").assertExists()
        rule.onNodeWithContentDescription("Shuffle").assertExists()
        assertEquals(listOf("m.mp3", "b.mp3"), fetched)
    }

    private fun copies() = File(rule.activity.cacheDir, "shared").walk().filter { it.isFile }.map { it.name }.toList()

    @Test
    fun theCopyOfAFileTheQueueHasPassedIsDeleted() {
        open()

        tap("Next")
        tap("Next")

        assertEquals(listOf("z.ogg"), copies())
        rule.runOnUiThread { model.back() }
        assertEquals(emptyList<String>(), copies())
    }

    @Test
    fun aCopyHandedToAnotherAppStaysForIt() {
        open()
        model.onShareReady = {}
        tap("Open with another app")

        tap("Next")

        assertEquals(listOf("b.mp3", "m.mp3"), copies().sorted())
    }

    @Test
    fun skippingAheadStopsTheFetchOfTheFileLeftBehind() {
        open()
        val wait = CompletableDeferred<Unit>()
        var stopped = 0
        model.onShare = { entry ->
            model.sharing(entry) {
                try {
                    wait.await()
                } catch (cancelled: CancellationException) {
                    stopped++
                    throw cancelled
                }
                copy(entry)
            }
        }

        tap("Next")
        tap("Next")

        assertEquals(1, stopped)
        rule.runOnUiThread { model.back() }
        assertEquals(2, stopped)
    }

    @Test
    @Config(sdk = [35], qualifiers = "w320dp-h640dp")
    fun theControlsFitANarrowPhoneWithLargeText() {
        open(fontScale = 2f)

        for (control in listOf("Shuffle", "Previous", "Play", "Next", "Repeat: off", "Sleep timer: Off")) {
            rule.onNodeWithContentDescription(control)
                .assertIsDisplayed()
                .assertWidthIsAtLeast(48.dp)
                .assertHeightIsAtLeast(48.dp)
        }
        rule.onNodeWithContentDescription("Next").assertIsEnabled()
    }
}
