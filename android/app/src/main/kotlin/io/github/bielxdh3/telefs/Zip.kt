package io.github.bielxdh3.telefs

import java.io.ByteArrayOutputStream
import java.io.IOException
import java.io.InputStream
import java.util.zip.Deflater
import java.util.zip.ZipEntry
import java.util.zip.ZipOutputStream
import kotlinx.coroutines.CancellationException

/** What goes in a ZIP at [path]; a folder ends in "/" and has nothing to [open]. */
class ZipItem(val path: String, val size: Long, val modified: Long, val open: (() -> InputStream)?)

/** The file at [path] could not be read whole: there is no ZIP. */
class ZipFailed(val path: String, cause: Throwable? = null) : IOException(path, cause)

// Compressing these again costs battery and saves nothing.
private val PACKED = setOf(
    "jpg", "jpeg", "png", "gif", "webp", "heic", "heif", "avif",
    "mp4", "m4v", "mov", "webm", "mkv", "3gp", "mp3", "m4a", "aac", "ogg", "opus", "flac",
    "zip", "7z", "rar", "gz", "bz2", "xz", "zst", "apk", "jar", "docx", "xlsx", "pptx",
)

private const val STEP = 1 shl 20

/** What was zipped and not yet taken. */
private class Made : ByteArrayOutputStream() {
    private var taken = 0

    val waiting get() = count - taken

    fun take(into: ByteArray, off: Int, len: Int): Int {
        val n = minOf(len, waiting)
        buf.copyInto(into, off, taken, taken + n)
        taken += n
        if (taken == count) {
            reset()
            taken = 0
        }
        return n
    }
}

/**
 * The ZIP of [items], made as it is read: one file open at a time and no more than a piece of it in
 * memory, so it needs no file of its own. A failure is thrown by the read that meets it. [verify]
 * has the last word before the ZIP is completed, so a ZIP that fails it is never whole.
 */
class ZipStream(
    items: List<ZipItem>,
    private val alive: () -> Boolean = { true },
    private val progress: (Long) -> Unit = {},
    private val verify: () -> Unit = {},
) : InputStream() {
    /** The bytes of the files that are in so far. */
    var done = 0L
        private set

    private val left = items.iterator()
    private val made = Made()

    // UTF-8 names are marked as such, and ZIP64 is written when sizes or the count call for it.
    private val zip = ZipOutputStream(made, Charsets.UTF_8)
    private val piece = ByteArray(STEP)
    private var item: ZipItem? = null
    private var source: InputStream? = null
    private var count = 0L
    private var finished = false

    override fun read(): Int {
        val one = ByteArray(1)
        return if (read(one, 0, 1) < 0) -1 else one[0].toInt() and 0xff
    }

    override fun read(b: ByteArray, off: Int, len: Int): Int {
        if (len == 0) return 0
        while (made.waiting == 0) {
            if (finished) return -1
            advance()
        }
        return made.take(b, off, len)
    }

    private fun advance() {
        if (!alive()) throw CancellationException("The ZIP was cancelled")
        val file = item
        val from = source
        if (file == null || from == null) return next()
        val read = reading(file) { from.read(piece) }
        if (read < 0) {
            reading(file) { from.close() }
            source = null
            item = null
            if (count != file.size) throw ZipFailed(file.path)
            zip.closeEntry()
        } else {
            count += read
            if (count > file.size) throw ZipFailed(file.path)
            zip.write(piece, 0, read)
            done += read
            progress(done)
        }
    }

    private fun next() {
        if (!left.hasNext()) {
            verify()
            zip.finish()
            finished = true
            return
        }
        val next = left.next()
        // Level 0 keeps the bytes as they are; the "stored" method would need each file read twice.
        val packed = next.path.substringAfterLast('.', "").lowercase() in PACKED
        zip.setLevel(if (packed) Deflater.NO_COMPRESSION else Deflater.DEFAULT_COMPRESSION)
        zip.putNextEntry(ZipEntry(next.path).apply { if (next.modified > 0) time = next.modified })
        val open = next.open ?: return zip.closeEntry()
        count = 0
        item = next
        source = reading(next) { open() }
    }

    private fun <T> reading(file: ZipItem, work: () -> T): T = try {
        work()
    } catch (cancelled: CancellationException) {
        throw cancelled
    } catch (failure: Exception) {
        // A read stopped by the cancellation is not the file's fault.
        if (!alive()) throw CancellationException("The ZIP was cancelled")
        throw ZipFailed(file.path, failure)
    }

    override fun close() {
        runCatching { source?.close() }
        source = null
        // Only frees the compressor: an unfinished ZIP stays unfinished.
        runCatching { zip.close() }
    }
}

/** [name] without what a drive, and so a computer, does not take in a file's name. */
fun driveName(name: String) = name.map { if (it < ' ' || it in "<>:\"/\\|?*") '_' else it }.joinToString("")
    .trimEnd('.', ' ').ifEmpty { "_" }

/** [name] as one part of a path in a ZIP: it must not make folders or climb out of one. */
private fun part(name: String) = name.replace('/', '_').replace('\\', '_')
    .let { if (it.isEmpty() || it == "." || it == "..") "_" else it }

/** A name for [wanted] that no other in this folder of the ZIP has, whatever the case. */
private fun MutableSet<String>.claim(wanted: String) = freeName(part(wanted), this).also { add(it.lowercase()) }

/**
 * The [picked] files and folders of a drive, each folder with all that is in it, never what is in
 * the recycle bin.
 */
fun driveZip(entries: List<Entry>, picked: Set<Int>, contents: (Entry) -> InputStream): List<ZipItem> {
    val gone = binned(entries)
    val byId = entries.associateBy { it.id }
    val inside = entries.groupBy { it.parent }
    val items = mutableListOf<ZipItem>()
    fun add(level: List<Entry>, under: String) {
        val taken = mutableSetOf<String>()
        for (entry in level.filter { it.id !in gone }.sortedByDescending { it.isFolder }) {
            val path = under + taken.claim(entry.name)
            if (entry.isFolder) {
                items += ZipItem("$path/", 0, entry.changedMs, null)
                add(inside[entry.id].orEmpty(), "$path/")
            } else {
                items += ZipItem(path, entry.size, entry.changedMs) { contents(entry) }
            }
        }
    }
    // What is inside a chosen folder comes with it.
    val alone = entries.filter { entry ->
        entry.id in picked && generateSequence(entry.parent) { byId[it]?.parent }.none { it in picked }
    }
    add(alone, "")
    return items
}

/** The phone's folder [name] with all its [files] and [folders], empty ones included. */
fun phoneZip(name: String, files: List<PhoneFile>, folders: List<String>, open: (String) -> InputStream): List<ZipItem> {
    val top = part(name)
    val items = mutableListOf(ZipItem("$top/", 0, 0, null))
    // The phone's own names are apart already, except for case, which only a computer minds.
    val named = mutableMapOf("" to "$top/")
    val taken = mutableMapOf<String, MutableSet<String>>()
    fun path(under: String, name: String) = named.getValue(under) + taken.getOrPut(under) { mutableSetOf() }.claim(name)
    fun folder(at: String) {
        if (at in named) return
        val above = at.substringBeforeLast('/', "")
        folder(above)
        val path = path(above, at.substringAfterLast('/')) + "/"
        named[at] = path
        items += ZipItem(path, 0, 0, null)
    }
    folders.filterNot(::passing).sorted().forEach(::folder)
    for (file in files.filterNot { passing(it.path) }) {
        val above = file.path.substringBeforeLast('/', "")
        folder(above)
        items += ZipItem(path(above, file.path.substringAfterLast('/')), file.size, file.modified) { open(file.source) }
    }
    return items
}

/** No less than the ZIP of [items] takes: nothing is counted on compressing. */
fun zipEstimate(items: List<ZipItem>): Long =
    1024 + items.sumOf { it.size + it.size / 1000 + 256 + 2 * it.path.toByteArray().size }

/** The ZIP being made in the drive. */
data class ZipWork(val name: String, val done: Long, val total: Long)

/** Why a ZIP was not made: the file [path] that failed, or the [missing] bytes of room. */
data class ZipNote(val path: String? = null, val missing: Long = 0)
