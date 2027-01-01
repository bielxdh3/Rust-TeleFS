package io.github.bielxdh3.telefs

import android.app.Activity
import android.app.KeyguardManager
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
import java.io.FileNotFoundException
import java.io.FileOutputStream
import java.io.IOException
import java.time.Duration
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.cancel
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withContext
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
import org.robolectric.shadows.ShadowSystemClock

/** Stands in for the documents provider the system picker created a file in. */
class CreatedDocumentProvider : ContentProvider() {
    val file get() = File(context!!.filesDir, "picked-document")
    var deleted = false
    var refuses = false

    override fun onCreate() = true

    override fun openFile(uri: Uri, mode: String): ParcelFileDescriptor {
        if (refuses) throw FileNotFoundException("the provider refused")
        return ParcelFileDescriptor.open(file, ParcelFileDescriptor.parseMode(mode) or ParcelFileDescriptor.MODE_CREATE)
    }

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
    private lateinit var hold: () -> HeldDrive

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
        hold = ExportHost.hold
        ExportHost.exporter = writing()
        UploadHost.io = Dispatchers.Main
        shadowOf(MimeTypeMap.getSingleton()).addExtensionMimeTypeMapping("pdf", "application/pdf")
        shadowOf(MimeTypeMap.getSingleton()).addExtensionMimeTypeMapping("txt", "text/plain")
        documents = Robolectric.buildContentProvider(CreatedDocumentProvider::class.java).create("documents.test").get()
        val info = app.packageManager.resolveContentProvider(authority, PackageManager.GET_META_DATA)!!
        shares = Robolectric.buildContentProvider(ShareProvider::class.java).create(info).get()
        controller = Robolectric.buildActivity(MainActivity::class.java).setup()
        idle()
        model.qrScanned()
        model.openDrive(state.drives.first().id)
        model.openFile(state.entries.single { it.name == "Contrato aluguel.pdf" }.id)
    }

    @Test
    fun onlyACopyShorterThanItsFileIsRemovedAsPartial() {
        documents.file.writeText("half")

        dropPartialDocument(app, document.toString(), 4)
        assertEquals(false, documents.deleted)
        dropPartialDocument(app, document.toString(), 20)

        assertEquals(true, documents.deleted)
    }

    @After
    fun restore() {
        ExportHost.exporter = exporter
        ExportHost.hold = hold
        ExportHost.openDrive = { null }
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
        assertEquals("text/plain", request.type)
        assertEquals("DEMO-Contrato aluguel.pdf.txt", request.getStringExtra(Intent.EXTRA_TITLE))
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
    fun aDownloadPickerResultDoesNotWriteAfterTheAppLockTimesOut() {
        val request = askToSave()
        shadowOf(app.getSystemService(KeyguardManager::class.java)).setIsDeviceSecure(true)
        val lock = ViewModelProvider(activity)[AppViewModel::class.java].lock(activity)
        lock.set(true)
        lock.stopped()
        ShadowSystemClock.advanceBy(Duration.ofMillis(LOCK_AFTER_MS))
        lock.started()
        assertTrue(lock.locked)

        answer(request, Activity.RESULT_OK)

        assertFalse(documents.file.exists())
        assertEquals(FileNote.SaveFailed, state.fileNote)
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
    fun aDownloadIsNotFilledFromTheDriveOpenedSince() {
        ExportHost.openDrive = { "the one picked from" }
        val request = askToSave()
        // Another drive is opened while the picker is up; the same id means another file there.
        ExportHost.openDrive = { "another" }

        answer(request, Activity.RESULT_OK)

        assertTrue(documents.deleted)
        assertFalse(documents.file.exists())
    }

    @Test
    fun aDownloadIsCheckedAgainstTheDriveThatIsRead() {
        ExportHost.openDrive = { "the one picked from" }
        val request = askToSave()
        // Opened between the look at which drive is open and the read of the file.
        ExportHost.hold = { HeldDrive("another", writing()) }

        answer(request, Activity.RESULT_OK)

        assertTrue(documents.deleted)
        assertFalse(documents.file.exists())
    }

    @Test
    fun aCopyToShareIsNotReadFromADriveOtherThanTheFiles() {
        val other = HeldDrive("another", writing())

        assertThrows(IOException::class.java) { runBlocking { shareCopy(app, 1, "a.txt", other, from = "asked on") } }

        assertTrue(copies.isEmpty())
    }

    private fun leftCopies() = File(app.cacheDir, "shared").listFiles().orEmpty().toList()

    @Test
    fun aCopyAbandonedBeforeItStartsIsNotFetched() {
        var fetched = false
        ExportHost.exporter = FileExporter { _, _ -> fetched = true }

        runBlocking {
            launch {
                cancel()
                shareCopy(app, 1, "a.txt")
            }.join()
        }

        assertFalse(fetched)
        assertEquals(emptyList<File>(), leftCopies())
    }

    // As a kept copy is read: nothing suspends, so the cancel is not seen on the way.
    @Test
    fun aCopyAbandonedWhileItIsWrittenLeavesNothing() {
        ExportHost.exporter = FileExporter { _, dest ->
            currentCoroutineContext().cancel()
            FileOutputStream(dest.fileDescriptor).write(bytes)
        }

        runBlocking { launch { shareCopy(app, 1, "a.txt") }.join() }

        assertEquals(emptyList<File>(), leftCopies())
    }

    @Test
    fun aShareIsReadFromTheDriveItWasAskedOn() {
        var open = "asked on"
        fun of(drive: () -> String) = FileExporter { _, dest ->
            FileOutputStream(dest.fileDescriptor).write(drive().toByteArray())
        }
        ExportHost.exporter = of { open }
        ExportHost.hold = { open.let { taken -> HeldDrive(taken, of { taken }) } }

        model.share()
        open = "opened since"
        idle()

        assertEquals("asked on", copies.single().readText())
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
        assertEquals("text/plain", send.type)
        @Suppress("DEPRECATION")
        val uri = send.getParcelableExtra<Uri>(Intent.EXTRA_STREAM)!!
        assertEquals(authority, uri.authority)
        assertEquals(uri, send.clipData!!.getItemAt(0).uri)
        assertTrue(send.flags and Intent.FLAG_GRANT_READ_URI_PERMISSION != 0)
        assertEquals(0, send.flags and Intent.FLAG_GRANT_WRITE_URI_PERMISSION)

        val copy = copies.single()
        assertEquals("DEMO-Contrato aluguel.pdf.txt", copy.name)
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
    fun aFailedOpenSaysItCouldNotOpen() {
        ExportHost.exporter = writing(fail = true)

        model.openWith()
        idle()

        assertEquals(FileNote.OpenFailed, state.fileNote)
        assertFalse(state.opening)
    }

    @Test
    fun whileTheCopyToOpenIsBeingMadeTheScreenSaysSo() {
        val gate = CompletableDeferred<Unit>()
        ExportHost.exporter = FileExporter { _, _ -> gate.await() }

        model.openWith()
        idle()
        assertTrue(state.opening)

        gate.complete(Unit)
        idle()
        assertFalse(state.opening)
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
    /** An export that finishes only when told to and, like the blocking bridge call, ignores cancellation. */
    private fun held(gates: MutableList<CompletableDeferred<Unit>>) = FileExporter { _, dest ->
        val gate = CompletableDeferred<Unit>().also { gates += it }
        withContext(NonCancellable) { gate.await() }
        FileOutputStream(dest.fileDescriptor).write(bytes)
    }

    @Test
    fun aCopyThatFinishesAfterTheAppIsClosedIsRemoved() {
        val gates = mutableListOf<CompletableDeferred<Unit>>()
        ExportHost.exporter = held(gates)
        share()
        controller.pause().stop().destroy()

        gates.single().complete(Unit)
        idle()

        assertTrue(copies.isEmpty())
    }

    @Test
    fun aPartialCopyOfADeadProcessIsRemovedAtOnce() {
        val partial = File(shared, "dead.part/Contrato aluguel.pdf")
        partial.parentFile!!.mkdirs()
        partial.writeBytes(bytes)

        deleteShares(app, SHARE_KEPT_MS)

        assertFalse(partial.exists())
    }

    @Test
    fun aLongCopyIsNotRemovedWhileWrittenAndIsKeptFromWhenItIsReady() {
        ExportHost.exporter = FileExporter { _, dest ->
            // As if the export had been running for two hours when the activity is recreated.
            shared.listFiles()!!.single().setLastModified(System.currentTimeMillis() - 2 * SHARE_KEPT_MS)
            deleteShares(app, SHARE_KEPT_MS)
            FileOutputStream(dest.fileDescriptor).write(bytes)
        }

        assertNotNull(share())

        val copy = copies.single()
        assertTrue(System.currentTimeMillis() - copy.parentFile!!.lastModified() < 60_000)
    }

    @Test
    fun signingOutForgetsTheShareBeingPrepared() {
        val gates = mutableListOf<CompletableDeferred<Unit>>()
        ExportHost.exporter = held(gates)
        val file = state.fileId!!
        share()
        model.signOut()
        model.qrScanned()
        model.openDrive(state.drives.first().id)
        model.openFile(file)

        share()
        assertEquals(2, gates.size)
        gates[0].complete(Unit)
        idle()
        assertNull(shadowOf(activity).nextStartedActivity)

        gates[1].complete(Unit)
        idle()
        assertEquals(Intent.ACTION_CHOOSER, shadowOf(activity).nextStartedActivity?.action)
        assertEquals(1, copies.size)
    }

    @Test
    fun aDocumentThatDoesNotOpenIsNotDeleted() {
        val request = askToSave()
        documents.file.writeText("the file the user picked to overwrite")
        documents.refuses = true

        answer(request, Activity.RESULT_OK)

        assertFalse(documents.deleted)
        assertEquals("the file the user picked to overwrite", documents.file.readText())
        assertEquals(FileNote.SaveFailed, state.fileNote)
    }

    @Test
    fun aDownloadNeverOverwritesADocumentThatHasContent() {
        val request = askToSave()
        documents.file.writeText("the user's own file")

        answer(request, Activity.RESULT_OK)

        assertFalse(documents.deleted)
        assertEquals("the user's own file", documents.file.readText())
        assertEquals(FileNote.SaveOccupied, state.fileNote)
        assertFalse(state.file!!.onPhone)
    }

    @Test
    fun aNameTooLongForThePhoneIsCutAndKeepsItsExtension() {
        for (start in listOf("a", "\u00e9", "\ud83d\ude00")) {
            val copy = runBlocking { shareCopy(app, 1, start.repeat(300) + ".pdf") }
            assertTrue(copy.name.toByteArray().size <= 255)
            assertTrue(copy.name.startsWith(start))
            assertTrue(copy.name.endsWith("$start.pdf"))
            assertEquals(String(bytes), copy.readText())
        }
    }

    @Test
    fun aShareThatFinishesInTheBackgroundIsOfferedOnReturn() {
        val gates = mutableListOf<CompletableDeferred<Unit>>()
        ExportHost.exporter = held(gates)
        share()
        controller.pause().stop()

        gates.single().complete(Unit)
        idle()
        assertNull(shadowOf(activity).nextStartedActivity)

        controller.restart().start().resume()
        idle()
        assertEquals(Intent.ACTION_CHOOSER, shadowOf(activity).nextStartedActivity?.action)
        controller.pause().stop().restart().start().resume()
        idle()
        assertNull(shadowOf(activity).nextStartedActivity)
    }

}
