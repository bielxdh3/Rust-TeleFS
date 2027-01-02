package io.github.bielxdh3.telefs

import java.io.IOException
import kotlin.coroutines.coroutineContext
import kotlinx.coroutines.CompletableDeferred
import org.junit.Assert.assertEquals
import org.junit.Test

class DownloadsTest {
    private val model = AppModel().apply {
        qrScanned()
        openDrive(state.drives.first().id)
    }
    private val file = model.state.entries.first { !it.isFolder }
    private val more = CompletableDeferred<Unit>()
    private var reached = 0L

    private fun only() = model.state.downloads.single()

    /** Writes ten bytes, waits for [more], then writes the rest. */
    private fun download() = model.saving(file.id, "content://saved/1") {
        val control = coroutineContext[SaveControl]
        control?.step(10)
        reached = 10
        more.await()
        control?.step(20)
        reached = 20
    }

    @Test
    fun aDownloadIsListedWithItsProgressUntilItIsDone() {
        download()

        assertEquals(file.name to 10L, only().name to only().done)
        assertEquals(DownloadStatus.Active, only().status)
        more.complete(Unit)

        assertEquals(DownloadStatus.Done, only().status)
    }

    @Test
    fun aPausedDownloadWaitsUntilItIsResumed() {
        download()
        model.toggleDownload(only().key)
        more.complete(Unit)

        assertEquals(10L, reached)
        assertEquals(DownloadStatus.Paused, only().status)
        model.toggleDownload(only().key)

        assertEquals(20L, reached)
        assertEquals(DownloadStatus.Done, only().status)
    }

    @Test
    fun aDownloadThatFailsSaysSo() {
        model.saving(file.id, "content://saved/1") { throw IOException("no space") }

        assertEquals(DownloadStatus.Failed, only().status)
    }

    @Test
    fun aCancelledDownloadStopsAndLeavesTheList() {
        download()
        model.cancelDownload(only().key)
        more.complete(Unit)

        assertEquals(10L, reached)
        assertEquals(emptyList<Download>(), model.state.downloads)
    }

    @Test
    fun onlyAFinishedDownloadOpens() {
        val opened = mutableListOf<String>()
        model.onOpenDownload = { opened += it.document }
        download()

        model.openDownload(only().key)
        assertEquals(emptyList<String>(), opened)
        more.complete(Unit)
        model.openDownload(only().key)

        assertEquals(listOf("content://saved/1"), opened)
    }

    @Test
    fun aDownloadCutOffByTheAppClosingHasItsPartialFileRemovedOnce() {
        val marks = MemoryMarks()
        val dropped = mutableListOf<Pair<String, Long>>()
        fun started() = AppModel(marks = marks, dropPartial = { dropped += it.document to it.size }).apply {
            qrScanned()
            openDrive(state.drives.first().id)
        }
        val before = started()
        val file = before.state.entries.first { !it.isFolder }
        before.saving(file.id, "content://saved/done") {}
        // Nothing written yet: the document may be one the person picked that already had something.
        before.saving(file.id, "content://saved/untouched") { CompletableDeferred<Unit>().await() }
        before.saving(file.id, "content://saved/partial") {
            coroutineContext[SaveControl]?.step(10)
            CompletableDeferred<Unit>().await()
        }

        started()
        started()

        assertEquals(listOf("content://saved/partial" to file.size), dropped)
    }

    @Test
    fun theListOfDownloadsIsStillThereAfterARestart() {
        val marks = MemoryMarks()
        fun started() = AppModel(marks = marks).apply {
            qrScanned()
            openDrive(state.drives.first().id)
        }
        val before = started()
        val id = before.state.entries.first { !it.isFolder }.id
        before.saving(id, "content://saved/1") {}
        before.saving(id, "content://saved/2") { CompletableDeferred<Unit>().await() }

        val after = started()

        // The one that was still running did not finish, and the list says so.
        assertEquals(
            listOf("content://saved/1" to DownloadStatus.Done, "content://saved/2" to DownloadStatus.Failed),
            after.state.downloads.map { it.document to it.status },
        )
        after.signOut()
        assertEquals(emptyList<Download>(), started().state.downloads)
    }
}
