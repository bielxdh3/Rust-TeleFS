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
