package io.github.bielxdh3.telefs

import io.github.bielxdh3.telefs.upload.FakeUploadExecutor
import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

// The service is not restarted by the system, so after the process died the queue sat still until
// the user changed something in it.
class AppForegroundTest {
    private val executor = FakeUploadExecutor { }

    /** What the screen asked of the service: true with a new upload, which asks for notifications. */
    private val asked = mutableListOf<Boolean>()

    private fun foreground() {
        val model = AppModel(executor = executor)
        model.onUploadAction = { asked += it }
        model.foregrounded()
    }

    @Test
    fun comingToTheForegroundSendsWhatIsQueuedWithoutAskingForNotifications() {
        executor.add("a.mp4", 100)

        foreground()

        assertEquals(listOf(false), asked)
    }

    @Test
    fun aQueuedUploadBehindAPausedAndAFailedOneIsStillSent() {
        executor.add("paused.mp4", 100)
        executor.pauseAll()
        executor.fail(executor.add("failed.mp4", 100).toULong())
        executor.add("queued.mp4", 100)

        foreground()

        assertEquals(listOf(false), asked)
    }

    @Test
    fun nothingStartsForAQueueThatIsEmptyPausedFailedOrSent() {
        foreground()
        executor.add("sent.mp4", 100)
        executor.step()
        foreground()
        executor.add("paused.mp4", 100)
        executor.pauseAll()
        executor.fail(executor.add("failed.mp4", 100).toULong())
        foreground()

        assertEquals(emptyList<Boolean>(), asked)
    }

    @Test
    fun theActivityTellsTheModelWhenItBecomesVisible() {
        val source = File("src/main/kotlin/io/github/bielxdh3/telefs/MainActivity.kt").readText()

        assertTrue(Regex("""fun onStart\(\)[^}]*model\.foregrounded\(\)""").containsMatchIn(source))
    }
}
