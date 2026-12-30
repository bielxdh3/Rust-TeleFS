package io.github.bielxdh3.telefs

import kotlin.coroutines.AbstractCoroutineContextElement
import kotlin.coroutines.CoroutineContext
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.first

enum class DownloadStatus { Active, Paused, Done, Failed }

/** A file being saved to the phone, at [document], or that was. */
data class Download(
    val key: Int,
    val name: String,
    val size: Long,
    val document: String,
    val done: Long = 0,
    val status: DownloadStatus = DownloadStatus.Active,
    /** The app closed while this was being written: the document may hold part of the file. */
    val cutOff: Boolean = false,
)

/** What the copy of a download reports to and waits on, found in its coroutine context. */
class SaveControl(private val report: (Long) -> Unit) : AbstractCoroutineContextElement(Key) {
    companion object Key : CoroutineContext.Key<SaveControl>

    val paused = MutableStateFlow(false)

    /** [done] bytes are written; returns when the download may go on. */
    suspend fun step(done: Long) {
        report(done)
        paused.first { !it }
    }
}

private const val PARTIAL = "Partial"

/** [download] as a line to keep across restarts. */
fun savedLine(download: Download) = listOf(
    // "Partial" is an unfinished download that has written into its document.
    if (download.done > 0 && download.status.let { it == DownloadStatus.Active || it == DownloadStatus.Paused }) {
        PARTIAL
    } else {
        download.status.name
    },
    download.size,
    download.document,
    download.name.replace('\t', ' ').replace('\n', ' '),
).joinToString("\t")

/** A kept line again: what had not finished when the app closed did not finish. */
fun savedDownload(index: Int, line: String): Download? {
    val parts = line.split('\t')
    if (parts.size != 4) return null
    val size = parts[1].toLongOrNull() ?: return null
    val done = parts[0] == DownloadStatus.Done.name
    val status = if (done) DownloadStatus.Done else DownloadStatus.Failed
    return Download(index + 1, parts[3], size, parts[2], if (done) size else 0, status, parts[0] == PARTIAL)
}
