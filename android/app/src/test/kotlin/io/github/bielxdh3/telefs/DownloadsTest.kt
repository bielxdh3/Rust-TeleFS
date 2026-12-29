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
}
