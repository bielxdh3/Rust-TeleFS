package io.github.bielxdh3.telefs

import android.content.ClipData
import android.content.ClipboardManager
import android.content.pm.PackageManager
import android.os.Looper
import android.webkit.MimeTypeMap
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isDialog
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.lifecycle.ViewModelProvider
import io.github.bielxdh3.telefs.upload.UploadHost
import java.io.File
import java.io.IOException
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle
import java.util.Locale
import kotlinx.coroutines.Dispatchers
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.rules.ExternalResource
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/** Copy image and file details, from the open file and from the viewer. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "w360dp-h640dp")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class ImageActionsTest {
    /** Copies are made on the main looper, so no real thread is left to race; set before the activity. */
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

    private val app get() = RuntimeEnvironment.getApplication()
    private val model get() = ViewModelProvider(rule.activity)[AppViewModel::class.java].model
    private val clipboard get() = app.getSystemService(ClipboardManager::class.java)
    private val folder get() = File(app.cacheDir, "shared/one")
    private val copied = "Image copied."

    @Before
    fun types() {
        shadowOf(MimeTypeMap.getSingleton()).addExtensionMimeTypeMapping("jpg", "image/jpeg")
        // The provider keeps its folders between tests; a new one forgets the last test's.
        val info = app.packageManager.resolveContentProvider("${app.packageName}.share", PackageManager.GET_META_DATA)!!
        Robolectric.buildContentProvider(ShareProvider::class.java).create(info)
    }

    private fun copy() = File(folder.apply { mkdirs() }, "photo.jpg").apply { writeText("pixels") }

    private fun openFile(name: String, share: () -> File = ::copy) {
        rule.runOnUiThread {
            model.qrScanned()
            model.openDrive(model.state.drives.first().id)
            model.onShare = { model.sharing(it) { share() } }
            model.select(Tab.Files)
            model.openFile(model.state.entries.single { it.name == name }.id)
        }
        rule.waitForIdle()
    }

    /** The copy is made in a coroutine on the main looper, which Compose does not wait for. */
    private fun settle() {
        rule.waitForIdle()
        shadowOf(Looper.getMainLooper()).idle()
        rule.waitForIdle()
    }

    private fun press(description: String) {
        rule.onNodeWithContentDescription(description).performClick()
        settle()
    }

    private fun assertImageOnClipboard() {
        val clip: ClipData = clipboard.primaryClip!!
        assertEquals("image/jpeg", clip.description.getMimeType(0))
        val uri = clip.getItemAt(0).uri
        assertEquals("content", uri.scheme)
        assertEquals("${app.packageName}.share", uri.authority)
        assertEquals("photo.jpg", uri.lastPathSegment)
    }

    @Test
    fun anImageIsCopiedAsAContentUriWithItsType() {
        openFile("IMG_2041.jpg")
        press("Copy image")
        assertImageOnClipboard()
        // Android 13 and later says it on its own.
        rule.onNodeWithText(copied).assertDoesNotExist()
    }

    @Test
    @Config(sdk = [29])
    fun beforeAndroid13TheAppSaysTheImageWasCopied() {
        openFile("IMG_2041.jpg")
        press("Copy image")
        assertImageOnClipboard()
        rule.onNodeWithText(copied).assertExists()
    }

    @Test
    fun aCopyThatFailsSaysSo() {
        openFile("IMG_2041.jpg") { throw IOException("the connection dropped") }
        press("Copy image")
        assertNull(clipboard.primaryClip)
        rule.onNodeWithText("Couldn’t copy the image. Try again.").assertExists()
    }

    @Test
    @Config(sdk = [29])
    fun theViewerCopiesTheImageItShowsAndKeepsItForTheHour() {
        openFile("IMG_2041.jpg")
        rule.runOnUiThread { model.openWith() }
        settle()
        // The viewer was left open for longer than a copy is kept.
        folder.setLastModified(System.currentTimeMillis() - 2 * SHARE_KEPT_MS)
        press("Copy image")
        assertImageOnClipboard()
        rule.onNodeWithText(copied).assertExists()
        deleteShares(app, SHARE_KEPT_MS)
        assertTrue(File(folder, "photo.jpg").isFile)
    }

    @Test
    fun signingOutTakesTheImageOffTheClipboard() {
        openFile("IMG_2041.jpg")
        press("Copy image")
        rule.runOnUiThread { model.signOut() }
        settle()
        // The copy is gone, and with it what would only paste an error and show the file's name.
        assertNull(clipboard.primaryClip)
    }

    @Test
    fun signingOutLeavesWhatAnotherAppCopied() {
        openFile("IMG_2041.jpg")
        clipboard.setPrimaryClip(ClipData.newPlainText("note", "milk"))
        rule.runOnUiThread { model.signOut() }
        settle()
        assertEquals("milk", clipboard.primaryClip!!.getItemAt(0).text.toString())
    }

    @Test
    fun turningThePhoneKeepsTheCopyTheViewerShows() {
        openFile("IMG_2041.jpg")
        rule.runOnUiThread { model.openWith() }
        settle()
        folder.setLastModified(System.currentTimeMillis() - 2 * SHARE_KEPT_MS)
        rule.activityRule.scenario.recreate()
        settle()
        assertTrue(File(folder, "photo.jpg").isFile)
    }

    @Test
    fun onlyAnImageOffersToBeCopied() {
        openFile("Contrato aluguel.pdf")
        rule.onNodeWithContentDescription("Copy image").assertDoesNotExist()
        rule.onNodeWithContentDescription("File details").assertExists()
    }

    /** A detail and its label are one node, so TalkBack reads them together. */
    private fun detail(label: String, value: String): SemanticsNodeInteraction =
        rule.onNode(hasText(label) and hasText(value) and hasAnyAncestor(isDialog()))

    private fun date(locale: Locale) =
        DateTimeFormatter.ofLocalizedDate(FormatStyle.LONG).withLocale(locale).format(model.state.file!!.modified)

    @Test
    fun theDetailsGiveSizeDateTypeAndFolder() {
        openFile("IMG_2041.jpg")
        press("File details")
        detail("Size", "4.1 MB (4,300,000 bytes)").assertExists()
        detail("Date", date(Locale.US)).assertExists()
        detail("Type", "JPEG image").assertExists()
        detail("Folder", "My drive").assertExists()
        rule.onNodeWithText("Close").performClick()
        rule.onNode(isDialog()).assertDoesNotExist()
    }

    @Test
    @Config(qualifiers = "pt-rBR-w360dp-h640dp")
    fun theDetailsAreInPortugueseToo() {
        openFile("IMG_2041.jpg")
        press("Detalhes do arquivo")
        detail("Tamanho", "4,1 MB (4.300.000 bytes)").assertExists()
        detail("Data", date(Locale.forLanguageTag("pt-BR"))).assertExists()
        detail("Tipo", "Imagem JPEG").assertExists()
        detail("Pasta", "Meu drive").assertExists()
    }
}
