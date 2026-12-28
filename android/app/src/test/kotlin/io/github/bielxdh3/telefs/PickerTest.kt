package io.github.bielxdh3.telefs

import android.app.Activity
import android.content.ClipData
import android.content.ContentProvider
import android.content.ContentValues
import android.content.Intent
import android.database.Cursor
import android.database.MatrixCursor
import android.net.Uri
import android.provider.OpenableColumns
import androidx.activity.ComponentActivity
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.performClick
import io.github.bielxdh3.telefs.ui.App
import io.github.bielxdh3.telefs.ui.TeleFsTheme
import io.github.bielxdh3.telefs.upload.FakeUploadExecutor
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

/** Answers for two chosen files. Opening one would fail: only its name and size may be asked. */
class PickedProvider : ContentProvider() {
    override fun onCreate() = true

    override fun query(uri: Uri, projection: Array<String>?, selection: String?, args: Array<String>?, sort: String?): Cursor {
        val cursor = MatrixCursor(arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE))
        if (uri.lastPathSegment == "1") cursor.addRow(arrayOf<Any?>("Viagem.mp4", 5_000_000L))
        if (uri.lastPathSegment == "2") cursor.addRow(arrayOf<Any?>("notas/de hoje.txt", null))
        return cursor
    }

    override fun getType(uri: Uri): String? = null

    override fun insert(uri: Uri, values: ContentValues?): Uri? = null

    override fun delete(uri: Uri, selection: String?, args: Array<String>?) = 0

    override fun update(uri: Uri, values: ContentValues?, selection: String?, args: Array<String>?) = 0
}

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "w360dp-h640dp")
class PickerTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    private val fake = FakeUploadExecutor {}
    private val model = AppModel(executor = fake)
    private val state get() = model.state
    private var asked = 0

    init {
        model.onUploadAction = { added -> if (added) asked++ }
    }

    private fun signIn() {
        model.qrScanned()
        model.openDrive(state.drives.first().id)
    }

    private fun add(vararg files: PickedFile) = model.addFiles { files.toList() }

    private val queued get() = state.uploads.map { it.name to it.size }

    @Test
    fun chosenFilesAreQueuedWithTheirNameAndSizeInTheOpenFolder() {
        signIn()
        val folder = state.entries.single { it.name == "Documentos" }
        model.open(folder.id)
        add(PickedFile("a.pdf", 10), PickedFile("b.mp4", 20))
        assertEquals(listOf("a.pdf" to 10L, "b.mp4" to 20L), queued)
        assertTrue(state.uploads.all { it.folder == folder.id })
        assertEquals(1, asked)
    }

    @Test
    fun aTakenNameGetsANumberAsOnThePcAndReplacesNothing() {
        signIn()
        add(PickedFile("contrato ALUGUEL.pdf", 1), PickedFile("x", 2), PickedFile("x", 3))
        add(PickedFile("x", 4), PickedFile("Fotos", 5), PickedFile(".env", 6), PickedFile(".env", 7))
        assertEquals(
            listOf("contrato ALUGUEL (2).pdf", "x", "x (2)", "x (3)", "Fotos (2)", ".env", ".env (2)"),
            state.uploads.map { it.name },
        )
        model.open(state.entries.single { it.name == "Documentos" }.id)
        add(PickedFile("x", 8))
        assertEquals("x", state.uploads.last().name)
    }

    @Test
    fun anEmptyFileCanBeQueuedAndSent() {
        signIn()
        add(PickedFile("vazio.txt", 0))
        assertEquals(100, state.uploads.single().percent)
        fake.step()
        model.tick()
        assertEquals(UploadStatus.Done, state.uploads.single().status)
    }

    @Test
    fun nothingChosenOrNoOpenDriveQueuesNothing() {
        add(PickedFile("a", 1))
        signIn()
        add()
        assertTrue(fake.uploads().isEmpty())
        assertEquals(0, asked)
    }

    private fun pick(result: Int, vararg ids: Int) {
        Robolectric.buildContentProvider(PickedProvider::class.java).create("picked")
        signIn()
        model.select(Tab.Files)
        var shown by mutableStateOf(model.state)
        model.onChange = { shown = it }
        rule.setContent { TeleFsTheme(false) { App(model, shown) } }
        rule.onNode(hasText(rule.activity.getString(R.string.upload))).performClick()
        rule.waitForIdle()
        val request = shadowOf(rule.activity).nextStartedActivityForResult
        assertNotNull(request)
        assertEquals(Intent.ACTION_OPEN_DOCUMENT, request.intent.action)
        assertTrue(request.intent.getBooleanExtra(Intent.EXTRA_ALLOW_MULTIPLE, false))
        val data = ids.map { Uri.parse("content://picked/$it") }.takeIf { it.isNotEmpty() }?.let { uris ->
            val clip = ClipData.newRawUri(null, uris.first())
            uris.drop(1).forEach { clip.addItem(ClipData.Item(it)) }
            Intent().apply { clipData = clip }
        }
        rule.runOnUiThread { shadowOf(rule.activity).receiveResult(request.intent, result, data) }
        rule.waitForIdle()
    }

    @Test
    fun theUploadButtonOpensTheSystemPickerAndQueuesWhatWasChosen() {
        pick(Activity.RESULT_OK, 1, 2)
        assertEquals(listOf("Viagem.mp4" to 5_000_000L, "notas_de hoje.txt" to 0L), queued)
        assertEquals(Tab.Uploads, state.tab)
    }

    @Test
    fun aCancelledPickerDoesNothing() {
        pick(Activity.RESULT_CANCELED)
        assertTrue(state.uploads.isEmpty())
        assertEquals(Tab.Files, state.tab)
        assertEquals(0, asked)
    }
}

private var demoFiles = 0

/** What the other tests queue when any file will do. */
fun AppModel.addUpload() = addFiles { listOf(PickedFile("VID_${++demoFiles}.mp4", 310L * 1024 * 1024)) }
