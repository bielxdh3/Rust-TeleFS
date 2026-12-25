package io.github.bielxdh3.telefs

import android.app.Activity
import android.content.ContentProvider
import android.content.ContentValues
import android.content.Intent
import android.content.pm.PackageManager
import android.database.Cursor
import android.net.Uri
import android.os.Bundle
import android.os.Looper
import android.os.ParcelFileDescriptor
import android.webkit.MimeTypeMap
import androidx.core.content.FileProvider
import androidx.lifecycle.ViewModelProvider
import io.github.bielxdh3.telefs.upload.UploadHost
import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import kotlinx.coroutines.Dispatchers
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.Shadows.shadowOf
import org.robolectric.android.controller.ActivityController
import org.robolectric.annotation.Config

/** Stands in for the documents provider the system picker created a file in. */
class CreatedDocumentProvider : ContentProvider() {
    val file get() = File(context!!.filesDir, "picked-document")
    var deleted = false

    override fun onCreate() = true

    override fun openFile(uri: Uri, mode: String): ParcelFileDescriptor =
        ParcelFileDescriptor.open(file, ParcelFileDescriptor.parseMode(mode) or ParcelFileDescriptor.MODE_CREATE)

    override fun call(method: String, arg: String?, extras: Bundle?): Bundle? {
        if (method == "android:deleteDocument") deleted = file.delete()
        return Bundle()
    }

    override fun query(uri: Uri, projection: Array<String>?, selection: String?, args: Array<String>?, sort: String?): Cursor? = null

    override fun getType(uri: Uri): String? = null

    override fun insert(uri: Uri, values: ContentValues?): Uri? = null

    override fun delete(uri: Uri, selection: String?, args: Array<String>?) = 0

    override fun update(uri: Uri, values: ContentValues?, selection: String?, args: Array<String>?) = 0
}

/** Download and share of the open file, through the system. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class TransferTest {
    private val app get() = RuntimeEnvironment.getApplication()
    private val authority get() = "${app.packageName}.share"
    private val document = Uri.parse("content://documents.test/document/1")
    private val shared get() = File(app.cacheDir, "shared")
    private val copies get() = shared.walk().filter { it.isFile }.toList()

    private lateinit var documents: CreatedDocumentProvider
    private lateinit var shares: ContentProvider
    private lateinit var controller: ActivityController<MainActivity>
    private lateinit var exporter: FileExporter

    private val activity get() = controller.get()
    private val model get() = ViewModelProvider(activity)[AppViewModel::class.java].model
    private val state get() = model.state

    private val bytes = "contents of the file".toByteArray()

    private fun writing(fail: Boolean = false) = FileExporter { _, dest ->
        FileOutputStream(dest.fileDescriptor).write(bytes)
        if (fail) throw IOException("the connection dropped")
    }

    @Before
    fun open() {
        exporter = ExportHost.exporter
        ExportHost.exporter = writing()
        UploadHost.io = Dispatchers.Main
        shadowOf(MimeTypeMap.getSingleton()).addExtensionMimeTypeMapping("pdf", "application/pdf")
        documents = Robolectric.buildContentProvider(CreatedDocumentProvider::class.java).create("documents.test").get()
        val info = app.packageManager.resolveContentProvider(authority, PackageManager.GET_META_DATA)!!
        shares = Robolectric.buildContentProvider(ShareProvider::class.java).create(info).get()
        controller = Robolectric.buildActivity(MainActivity::class.java).setup()
        idle()
        model.qrScanned()
        model.openDrive(state.drives.first().id)
        model.openFile(state.entries.single { it.name == "Contrato aluguel.pdf" }.id)
    }

    @After
    fun restore() {
        ExportHost.exporter = exporter
        UploadHost.io = Dispatchers.IO
    }

    private fun idle() = shadowOf(Looper.getMainLooper()).idle()

    private fun askToSave(): Intent {
        model.download()
        idle()
        val request = shadowOf(activity).nextStartedActivityForResult
        assertNotNull(request)
        return request.intent
    }

    private fun answer(request: Intent, result: Int) {
        val data = if (result == Activity.RESULT_OK) Intent().setData(document) else null
        shadowOf(activity).receiveResult(request, result, data)
        idle()
    }

    private fun share(): Intent? {
        model.share()
        idle()
        return shadowOf(activity).nextStartedActivity
    }

    @Test
    fun downloadWritesIntoTheDocumentTheSystemCreated() {
        val request = askToSave()
        assertEquals(Intent.ACTION_CREATE_DOCUMENT, request.action)
        assertTrue(request.hasCategory(Intent.CATEGORY_OPENABLE))
        assertEquals("application/pdf", request.type)
        assertEquals("Contrato aluguel.pdf", request.getStringExtra(Intent.EXTRA_TITLE))
        assertFalse(state.file!!.onPhone)

        answer(request, Activity.RESULT_OK)

        assertEquals(String(bytes), documents.file.readText())
        assertEquals(FileNote.Downloaded, state.fileNote)
        assertTrue(state.file!!.onPhone)
    }

    @Test
    fun aDownloadStillLandsAfterTheScreenIsRecreated() {
        model.download()
        idle()
        val code = shadowOf(activity).nextStartedActivityForResult?.requestCode
        controller.recreate()
        idle()

        // The new activity has no record of the request in Robolectric: answer by its code.
        activity.activityResultRegistry.dispatchResult(code!!, Activity.RESULT_OK, Intent().setData(document))
        idle()

        assertEquals(String(bytes), documents.file.readText())
    }

    @Test
    fun aCancelledDownloadDoesNothing() {
        val request = askToSave()
        answer(request, Activity.RESULT_CANCELED)

        assertFalse(documents.file.exists())
        assertNull(state.fileNote)
        assertFalse(state.file!!.onPhone)
    }

    @Test
    fun aFailedDownloadLeavesNoFileAndSaysSo() {
        ExportHost.exporter = writing(fail = true)

        answer(askToSave(), Activity.RESULT_OK)

        assertTrue(documents.deleted)
        assertFalse(documents.file.exists())
        assertEquals(FileNote.SaveFailed, state.fileNote)
        assertFalse(state.file!!.onPhone)
    }

    @Test
    fun sharingHandsOutAReadOnlyUriOfACopyInTheCache() {
        val chooser = share()!!
        assertEquals(Intent.ACTION_CHOOSER, chooser.action)
        @Suppress("DEPRECATION")
        val send = chooser.getParcelableExtra<Intent>(Intent.EXTRA_INTENT)!!
        assertEquals(Intent.ACTION_SEND, send.action)
        assertEquals("application/pdf", send.type)
        @Suppress("DEPRECATION")
        val uri = send.getParcelableExtra<Uri>(Intent.EXTRA_STREAM)!!
        assertEquals(authority, uri.authority)
        assertEquals(uri, send.clipData!!.getItemAt(0).uri)
        assertTrue(send.flags and Intent.FLAG_GRANT_READ_URI_PERMISSION != 0)
        assertEquals(0, send.flags and Intent.FLAG_GRANT_WRITE_URI_PERMISSION)

        val copy = copies.single()
        assertEquals("Contrato aluguel.pdf", copy.name)
        assertEquals(String(bytes), copy.readText())
        shares.openFile(uri, "r")!!.close()
        assertThrows(SecurityException::class.java) { shares.openFile(uri, "w") }
    }

    @Test
    fun nothingOutsideTheSharedFolderCanBeHandedOut() {
        for (private in listOf(File(app.filesDir, "session"), File(app.cacheDir, "other"))) {
            assertThrows(IllegalArgumentException::class.java) { FileProvider.getUriForFile(app, authority, private) }
        }
    }

    @Test
    fun aFailedShareLeavesNoCopyAndSaysSo() {
        ExportHost.exporter = writing(fail = true)

        assertNull(share())

        assertTrue(copies.isEmpty())
        assertEquals(FileNote.ShareFailed, state.fileNote)
    }

    @Test
    fun oldCopiesAreRemovedAndSigningOutRemovesAll() {
        share()
        val old = copies.single()
        old.parentFile!!.setLastModified(System.currentTimeMillis() - SHARE_KEPT_MS - 60_000)
        share()
        assertFalse(old.exists())
        assertEquals(1, copies.size)

        model.signOut()
        idle()

        assertTrue(copies.isEmpty())
    }

    @Test
    fun offlineAFileThatIsOnlyInTheCloudIsNeitherSavedNorShared() {
        model.setOffline(true)
        model.download()
        assertNull(share())
        assertNull(shadowOf(activity).nextStartedActivityForResult)
        assertNull(state.fileNote)
    }
}
