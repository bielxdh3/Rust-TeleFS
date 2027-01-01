package io.github.bielxdh3.telefs

import java.io.IOException
import java.io.InputStream

/** What goes in a ZIP at [path]; a folder ends in "/" and has nothing to [open]. */
class ZipItem(val path: String, val size: Long, val modified: Long, val open: (() -> InputStream)?)

/** The file at [path] could not be read whole: there is no ZIP. */
class ZipFailed(val path: String, cause: Throwable? = null) : IOException(path, cause)

class ZipStream(
    items: List<ZipItem>,
    private val alive: () -> Boolean = { true },
    private val progress: (Long) -> Unit = {},
    private val verify: () -> Unit = {},
) : InputStream() {
    var done = 0L
        private set

    override fun read() = -1

    override fun read(b: ByteArray, off: Int, len: Int) = -1
}

fun driveZip(entries: List<Entry>, picked: Set<Int>, contents: (Entry) -> InputStream): List<ZipItem> = emptyList()

fun zipEstimate(items: List<ZipItem>): Long = 0

/** The ZIP being made in the drive. */
data class ZipWork(val name: String, val done: Long, val total: Long)

/** Why a ZIP was not made: the file [path] that failed, or the [missing] bytes of room. */
data class ZipNote(val path: String? = null, val missing: Long = 0)
