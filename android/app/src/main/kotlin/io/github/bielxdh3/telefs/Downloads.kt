package io.github.bielxdh3.telefs

import kotlin.coroutines.AbstractCoroutineContextElement
import kotlin.coroutines.CoroutineContext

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
class SaveControl : AbstractCoroutineContextElement(Key) {
    companion object Key : CoroutineContext.Key<SaveControl>

    /** [done] bytes are written; returns when the download may go on. */
    suspend fun step(done: Long) = Unit
}
