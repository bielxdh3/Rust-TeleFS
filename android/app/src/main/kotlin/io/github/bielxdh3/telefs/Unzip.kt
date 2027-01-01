package io.github.bielxdh3.telefs

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import java.io.FilterInputStream
import java.io.IOException
import java.io.InputStream
import kotlinx.coroutines.CancellationException

/** The most folders inside folders an entry may ask for. */
private const val MAX_DEPTH = 32

/** The most an extraction writes, whatever the phone has room for. */
private const val MAX_TOTAL = 16L shl 30

/** How an extraction is going, or, once [ended], went. */
data class Unzipping(
    /** The archive's name. */
    val name: String,
    val done: Long = 0,
    val total: Long = 0,
    val ended: Boolean = false,
    /** The folder made for it; null while nothing was. */
    val folder: String? = null,
    val extracted: List<String> = emptyList(),
    /** What was asked for and did not come out, as the archive names it. */
    val left: List<String> = emptyList(),
    val refusal: Refusal? = null,
)

/** The names [path] asks for, or null when any of them is not one the drive may have. */
fun zipPath(path: String): List<String>? {
    if (path.startsWith('/') || path.startsWith('\\')) return null
    val parts = path.split('/', '\\').filter { it.isNotEmpty() }
    return parts.takeIf { it.isNotEmpty() && it.size <= MAX_DEPTH && it.all(::allowed) }
}

// The rules of crates/core/src/path.rs: "." and ".." fall to the trailing dot, drive letters to ':'.
private fun allowed(name: String): Boolean {
    if (name.length > 255 || name.any { it < ' ' || it in "<>:\"/\\|?*" }) return false
    if (name.endsWith('.') || name.endsWith(' ')) return false
    return !reserved(name)
}

/** A name Windows keeps for a device, with any extension. */
internal fun reserved(name: String): Boolean {
    val stem = name.substringBefore('.').trimEnd(' ').uppercase()
    if (stem in setOf("CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$")) return true
    return (stem.length == 4 && (stem.startsWith("COM") || stem.startsWith("LPT")) && stem[3] in "123456789¹²³")
}

private fun folderName(archive: String) =
    archive.substringBeforeLast('.').trimEnd('.', ' ').takeIf { it.isNotEmpty() && allowed(it) } ?: "ZIP"

/** One extraction. Its stop is its own: one started afterwards does not undo it. */
class Extraction internal constructor(internal val begun: Unzipping) {
    @Volatile
    internal var stopped = false
        private set

    @Volatile
    internal var archive: Archive? = null

    internal fun stop() {
        stopped = true
        archive?.cancel()
    }
}

/** One extraction at a time, and what the screen shows of it. */
class Unzipper {
    var state by mutableStateOf<Unzipping?>(null)
        private set

    private var current: Extraction? = null

    val running get() = state?.ended == false

    /** What is returned is for [run], which may only begin after another one was started. */
    fun start(name: String) = Extraction(Unzipping(name)).also {
        current = it
        state = it.begun
    }

    /** What was extracted stays; the entry being written is dropped. */
    fun stop() {
        current?.stop()
    }

    /** Takes the result off the screen. */
    fun close() {
        stop()
        state = null
    }

    private class Folder(val id: Int, val taken: MutableSet<String>) {
        /** The folders made in this one, by the name the archive gave, in the drive's case rules. */
        val inside = mutableMapOf<String, Folder>()

        /** Where each name's numbering got to: an archive may give thousands of entries the same one. */
        private val reached = mutableMapOf<String, Int>()

        fun free(name: String): String {
            val key = nameKey(name)
            var n = reached[key] ?: 1
            while (nameKey(numbered(name, n)) in taken) n++
            reached[key] = n + 1
            return numbered(name, n).also { taken += nameKey(it) }
        }
    }

    /**
     * Writes, for [extraction], the entries of [open] into a new folder in [parent] of [drive]; [chosen]
     * are places in the listing, null for all of it. [room] is the free bytes where the drive keeps what
     * it is given.
     */
    suspend fun run(
        extraction: Extraction,
        open: () -> Archive,
        drive: Repository,
        parent: Int?,
        chosen: Set<Int>?,
        room: () -> Long,
    ) {
        var now = extraction.begun
        // Only while this is still the extraction on screen: one closed and another started keeps its own.
        fun show(next: Unzipping) {
            if (state === now) state = next
            now = next
        }
        var wanted = emptyList<ArchivedItem>()
        val extracted = mutableListOf<String>()
        // By place, not by name: a ZIP may give two entries the same one.
        val came = mutableSetOf<Int>()
        var folder: String? = null
        var refusal: Refusal? = null
        try {
            open().use { source ->
                extraction.archive = source
                val listing = listZip(source)
                // A folder of a list that stops part way may go on past it: it cannot come out whole.
                val cutShort = listing.more && chosen?.none { listing.items.getOrNull(it)?.directory == true } != true
                if (cutShort) throw ZipRefused(Refusal.TooMany)
                wanted = picked(listing.items, chosen)
                if (wanted.any { it.encrypted }) throw ZipRefused(Refusal.Password)
                var total = 0L
                for (item in wanted) {
                    if (item.size > MAX_TOTAL - total) throw ZipRefused(Refusal.TooBig)
                    total += item.size
                }
                // A few entries can ask for folders without end, and each one stays on the drive.
                val asked = mutableSetOf<String>()
                for (item in wanted) {
                    val path = zipPath(item.name) ?: continue
                    var at = ""
                    for (name in if (item.directory) path else path.dropLast(1)) {
                        at += "/" + nameKey(name)
                        asked += at
                    }
                    if (asked.size > MAX_ZIP_ENTRIES) throw ZipRefused(Refusal.TooMany)
                }
                // As for a file picked to send: what is copied leaves as much room again.
                if (total > room() / 2) throw ZipRefused(Refusal.NoSpace)
                show(now.copy(total = total))
                val into = drive.destination()
                var made: Folder? = null
                fun top(): Folder = made ?: run {
                    val taken = drive.entries.filter { it.parent == parent }.map { nameKey(it.name) }.toSet()
                    val name = freeName(folderName(now.name), taken)
                    Folder(drive.newFolder(parent, name), mutableSetOf()).also {
                        made = it
                        folder = name
                    }
                }
                var done = 0L
                for ((index, item) in wanted.withIndex()) {
                    if (extraction.stopped) break
                    val path = zipPath(item.name) ?: continue
                    try {
                        var at = top()
                        for (part in if (item.directory) path else path.dropLast(1)) {
                            val held = at
                            at = held.inside.getOrPut(nameKey(part)) {
                                Folder(drive.newFolder(held.id, held.free(part)), mutableSetOf())
                            }
                        }
                        if (item.directory) continue
                        if (item.size > room() / 2) throw ZipRefused(Refusal.NoSpace)
                        val name = at.free(path.last())
                        entryStream(source, item).use { raw ->
                            into.add(at.id, name, counted(raw, extraction) { read -> done += read; show(now.copy(done = done)) })
                        }
                        extracted += item.name
                        came += index
                    } catch (cancelled: CancellationException) {
                        throw cancelled
                    } catch (refused: ZipRefused) {
                        // No room for this one is no room for the rest.
                        if (refused.reason == Refusal.NoSpace) throw refused
                    } catch (_: Exception) {
                        // It is listed as not extracted.
                    }
                }
            }
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (refused: ZipRefused) {
            refusal = refused.reason
        } catch (_: Exception) {
            if (!extraction.stopped) refusal = Refusal.Failed
        } finally {
            extraction.archive = null
        }
        val left = wanted.filterIndexed { index, item -> !item.directory && index !in came }.map { it.name }
        show(now.copy(ended = true, folder = folder, extracted = extracted, left = left, refusal = refusal))
    }

    /** A chosen folder brings what is in it. */
    private fun picked(items: List<ArchivedItem>, chosen: Set<Int>?): List<ArchivedItem> {
        if (chosen == null) return items
        val folders = chosen.mapNotNull { items.getOrNull(it) }.filter { it.directory }.map { it.name }
        return items.filterIndexed { i, item -> i in chosen || folders.any { item.name.startsWith(it) } }
    }

    private fun counted(from: InputStream, extraction: Extraction, count: (Int) -> Unit) = object : FilterInputStream(from) {
        override fun read(into: ByteArray, off: Int, len: Int): Int {
            if (extraction.stopped) throw IOException("Stopped")
            return super.read(into, off, len).also { if (it > 0) count(it) }
        }
    }
}
