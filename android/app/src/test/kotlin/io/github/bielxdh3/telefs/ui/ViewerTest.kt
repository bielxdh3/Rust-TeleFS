package io.github.bielxdh3.telefs.ui

import android.graphics.Bitmap
import androidx.activity.ComponentActivity
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import io.github.bielxdh3.telefs.AppLock
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.Tab
import java.io.File
import java.util.zip.ZipEntry
import java.util.zip.ZipOutputStream
import kotlin.coroutines.CoroutineContext
import kotlinx.coroutines.launch
import kotlinx.coroutines.CoroutineDispatcher
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/** Runs nothing until told to: a read that takes its time. */
private class HeldReads : CoroutineDispatcher() {
    private val tasks = ArrayDeque<Runnable>()

    override fun dispatch(context: CoroutineContext, block: Runnable) {
        tasks.add(block)
    }

    val waiting get() = tasks.isNotEmpty()

    fun answerAll() {
        while (tasks.isNotEmpty()) tasks.removeFirst().run()
    }
}

/** A photo or a ZIP asked to be opened is shown by the app itself. */
@RunWith(org.robolectric.ParameterizedRobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "w360dp-h640dp")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class ViewerTest(private val round: Int) {
    companion object {
        @JvmStatic
        @org.robolectric.ParameterizedRobolectricTestRunner.Parameters(name = "round {0}")
        fun rounds() = (1..100).map { arrayOf<Any>(it) }
    }

    private val release = java.util.concurrent.CountDownLatch(1)

    @org.junit.Before
    fun holdIo() {
        if (round % 2 == 0) return
        repeat(maxOf(64, Runtime.getRuntime().availableProcessors())) {
            kotlinx.coroutines.CoroutineScope(kotlinx.coroutines.Dispatchers.IO).launch { release.await() }
        }
    }

    @org.junit.After
    fun freeIo() = release.countDown()

    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    private var model = AppModel()
    private val handedOut = mutableListOf<File>()

    private fun open(copy: File) {
        model.qrScanned()
        model.openDrive(model.state.drives.first().id)
        var state by mutableStateOf(model.state)
        model.onChange = { state = it }
        model.onShareReady = { handedOut += it }
        rule.setContent { TeleFsTheme(false) { App(model, state, AppLock(false, { false }, { 0 }) {}) { _, _ -> {} } } }
        rule.runOnUiThread {
            model.select(Tab.Files)
            val file = model.state.entries.first { !it.isFolder }
            model.openFile(file.id)
            model.openWith()
            model.sharing(file) { copy }
        }
    }

    // The test decides when the read is done, through the dispatcher the model is given.
    @Test
    fun aFileStillBeingReadShowsItsNameAndItsContentOnceRead() {
        val reads = HeldReads()
        model = AppModel(copies = reads)
        open(temp("note.txt").apply { writeText("only line") })
        rule.runOnUiThread { reads.answerAll() } // the copy to show
        rule.onNodeWithText("note.txt").assertExists()
        rule.onNodeWithText("only line").assertDoesNotExist()
        assertTrue("the viewer reads where the model was told to", reads.waiting)
        rule.runOnUiThread { reads.answerAll() }
        rule.onNodeWithText("only line").assertExists()
    }

    @Test
    fun aTextFileIsReadInTheApp() {
        open(temp("note.txt").apply { writeText("first line\nsecond line") })
        rule.waitUntil { rule.onAllNodesWithText("second line").fetchSemanticsNodes().isNotEmpty() }
        assertEquals(emptyList<File>(), handedOut)
    }

    // The person's own app wins; ours is for when there is none.
    @Test
    fun aFileWithADefaultAppIsHandedToIt() {
        model.hasDefaultApp = { true }
        val text = temp("note.txt").apply { writeText("x") }
        open(text)
        rule.waitForIdle()
        assertEquals(listOf(text), handedOut)
    }

    @Test
    fun aLongTextSaysThatOnlyItsStartIsShown() {
        open(temp("big.log").apply { writeText(("x".repeat(999) + "\n").repeat(300)) })
        val notice = "Only the start of the file is shown."
        rule.waitUntil { rule.onAllNodesWithText(notice).fetchSemanticsNodes().isNotEmpty() }
    }

    @Test
    fun aVideoAndASongPlayInTheApp() {
        open(temp("clip.mp4").apply { writeText("x") })
        rule.onNodeWithContentDescription("Play").assertExists()
        assertEquals(emptyList<File>(), handedOut)
        rule.runOnUiThread { model.back() }
        rule.runOnUiThread {
            model.openWith()
            model.sharing(model.state.file!!) { temp("song.mp3").apply { writeText("x") } }
        }
        rule.onNodeWithContentDescription("Play").assertExists()
        assertEquals(emptyList<File>(), handedOut)
    }

    private fun temp(name: String) = File(rule.activity.cacheDir, "shared/one/$name").apply { parentFile!!.mkdirs() }

    @Test
    fun aZipListsWhatIsInItAndBackClosesTheList() {
        val zip = temp("notes.zip")
        ZipOutputStream(zip.outputStream()).use {
            it.putNextEntry(ZipEntry("inside/letter.txt"))
            it.write(1)
        }
        open(zip)
        rule.onNodeWithText("inside/letter.txt").assertExists()
        assertEquals(emptyList<File>(), handedOut)
        rule.runOnUiThread { model.back() }
        rule.onNodeWithText("inside/letter.txt").assertDoesNotExist()
    }

    @Test
    fun aPhotoIsShownInTheApp() {
        val photo = temp("beach.png")
        photo.outputStream().use {
            Bitmap.createBitmap(8, 8, Bitmap.Config.ARGB_8888).compress(Bitmap.CompressFormat.PNG, 100, it)
        }
        open(photo)
        rule.waitUntil { handedOut.isNotEmpty() || runCatching { rule.onNodeWithContentDescription("beach.png").assertExists() }.isSuccess }
        rule.onNodeWithContentDescription("beach.png").assertExists()
    }
}
