package io.github.bielxdh3.telefs

import java.io.IOException
import java.time.LocalDate

/*
 * Archiving is a move to "/.Archive" that keeps the path below it, so other devices get it like any
 * move and nothing is sent again. It only takes files off the lists: it protects nothing.
 */

/** The top folder that holds what was archived. */
const val ARCHIVE_FOLDER = ".Archive"

/** An empty folder in it, which tells the app's archive from a folder the person named the same. */
const val ARCHIVE_MARK = ".telefs-archive"

/** As the drive compares them: two it keeps apart are never merged. */
internal fun Entry.named(other: String) = nameKey(name) == nameKey(other)

/** The ids of [tops] and of all inside them. */
fun under(entries: List<Entry>, tops: Set<Int>): Set<Int> {
    if (tops.isEmpty()) return tops
    val inside = entries.groupBy { it.parent }
    val all = tops.toMutableSet()
    val walk = ArrayDeque(tops)
    while (walk.isNotEmpty()) {
        for (child in inside[walk.removeFirst()].orEmpty()) if (all.add(child.id)) walk += child.id
    }
    return all
}

/** The archive of the drive [entries] lists, null when it has none. */
fun archiveRoot(entries: List<Entry>): Entry? {
    val root = entries.find { it.parent == null && it.isFolder && it.named(ARCHIVE_FOLDER) } ?: return null
    return root.takeIf { entries.any { it.parent == root.id && it.isFolder && it.named(ARCHIVE_MARK) } }
}

/** The ids of the archive's folder and of all in it. */
fun archived(entries: List<Entry>): Set<Int> = under(entries, setOfNotNull(archiveRoot(entries)?.id))

/** True when the person's own file or folder holds the archive's name. An empty folder is taken over. */
fun archiveTaken(entries: List<Entry>): Boolean {
    if (archiveRoot(entries) != null) return false
    val holder = entries.find { it.parent == null && it.named(ARCHIVE_FOLDER) } ?: return false
    return !holder.isFolder || entries.any { it.parent == holder.id }
}

/** Whether the file a backup would send to [parts] is in the archive, under the same name and size. */
fun archivedAlready(entries: List<Entry>, parts: List<String>, size: Long): Boolean {
    var at = archiveRoot(entries)?.id ?: return false
    for (name in parts.dropLast(1)) {
        at = entries.find { it.parent == at && it.isFolder && it.named(name) }?.id ?: return false
    }
    return entries.any { it.parent == at && !it.isFolder && it.name == parts.last() && it.size == size }
}

/**
 * One run of moves on [drive]. The drive is read once, and again only after a folder is made.
 * [receiving] are the folders a file is still being sent into: none of them is removed.
 */
private class Rearranging(private val drive: Repository, private val receiving: Set<Int>) {
    var entries = drive.entries
        private set

    fun entry(id: Int) = entries.find { it.id == id }

    private fun inside(parent: Int?) = entries.filter { it.parent == parent }

    private fun names(parent: Int?) = inside(parent).map { nameKey(it.name) }.toSet()

    /** The archive's own two folders, which nothing is merged into. */
    private fun own(folder: Entry): Boolean {
        val root = archiveRoot(entries)?.id ?: return false
        return folder.id == root || (folder.parent == root && folder.named(ARCHIVE_MARK))
    }

    /** The chosen items that are not inside another chosen one. */
    fun topmost(ids: Set<Int>) = entries.filter { item ->
        item.id in ids && generateSequence(item.parent) { entry(it)?.parent }.none { it in ids }
    }

    /** The names of the folders above [item], below [top]. */
    fun path(item: Entry, top: Int?): List<String> =
        generateSequence(item.parent?.let(::entry)) { it.parent?.let(::entry) }
            .takeWhile { it.id != top }
            .map { it.name }
            .toList()
            .asReversed()

    private fun make(parent: Int?, name: String): Int {
        drive.createFolder(parent, name)
        entries = drive.entries
        return entries.first { it.parent == parent && it.isFolder && it.name == name }.id
    }

    /** The folder [name] in [parent], made if it is not there. A file of that name is left alone. */
    fun folder(parent: Int?, name: String): Int =
        inside(parent).find { it.isFolder && it.named(name) && !own(it) }?.id
            ?: make(parent, freeName(name, names(parent)))

    /** The archive's folder, made and marked when the drive has none. */
    fun archive(): Int {
        archiveRoot(entries)?.let { return it.id }
        if (archiveTaken(entries)) throw IOException("$ARCHIVE_FOLDER is the person's own")
        val root = inside(null).find { it.named(ARCHIVE_FOLDER) }?.id ?: make(null, ARCHIVE_FOLDER)
        make(root, ARCHIVE_MARK)
        return root
    }

    /** Moves [item] into [parent], never over anything. A folder of its name there takes what it holds. */
    fun put(item: Entry, parent: Int?) {
        val same = inside(parent).takeIf { item.isFolder }
            ?.find { it.isFolder && it.id != item.id && it.named(item.name) && !own(it) }
        if (same == null) {
            val name = freeName(item.name, names(parent))
            drive.move(item.id, parent, name)
            entries = entries.map { if (it.id == item.id) it.copy(parent = parent, name = name) else it }
        } else {
            each(inside(item.id)) { put(it, same.id) }
            removeIfEmpty(item.id)
        }
    }

    /** False when it stays: it has something, or a file is on its way to it. */
    private fun removeIfEmpty(id: Int): Boolean {
        if (id in receiving || inside(id).isNotEmpty()) return false
        // The drive refuses one another device has just put something in: that one stays too.
        val gone = runCatching { drive.delete(id) }.isSuccess
        if (gone) entries = entries.filterNot { it.id == id }
        return gone
    }

    /** Removes the folders of the archive that [from] and those above it leave empty, up to [root]. */
    fun prune(from: Int?, root: Int) {
        var at = from
        while (at != null && at != root) {
            val above = entry(at)?.parent
            if (!removeIfEmpty(at)) return
            at = above
        }
    }

    fun delete(item: Entry) {
        if (item.isFolder) drive.deleteFolder(item.id) else drive.delete(item.id)
        val gone = under(entries, setOf(item.id))
        entries = entries.filterNot { it.id in gone }
    }

    /** Each in turn, whatever happens to the others; the first failure is thrown at the end. */
    fun <T> each(all: List<T>, act: (T) -> Unit) {
        var failed: Exception? = null
        for (one in all) {
            try {
                act(one)
            } catch (failure: Exception) {
                if (failed == null) failed = failure
            }
        }
        failed?.let { throw it }
    }
}

/** Moves [ids] into the archive, folders with what is inside. */
fun Repository.archive(ids: Set<Int>, receiving: Set<Int> = emptySet()) {
    val run = Rearranging(this, receiving)
    val out = archived(run.entries) + binned(run.entries)
    val chosen = run.topmost(ids).filter { it.id !in out }
    if (chosen.isEmpty()) return
    val root = run.archive()
    run.each(chosen) { item ->
        val parent = run.path(item, null).fold(root) { at, name -> run.folder(at, name) }
        // A move that failed leaves no empty folders behind in the archive.
        try {
            run.put(item, parent)
        } finally {
            run.prune(parent, root)
        }
    }
}

/** What of [ids] is in the archive and can be taken out or deleted: not its own two folders. */
private fun held(entries: List<Entry>, ids: Set<Int>): Set<Int> {
    val root = archiveRoot(entries)?.id ?: return emptySet()
    val inside = archived(entries)
    return ids.filterTo(mutableSetOf()) { id ->
        val item = entries.find { it.id == id }
        item != null && id in inside && id != root && !(item.parent == root && item.named(ARCHIVE_MARK))
    }
}

/** Takes [ids] out of the archive, back under the folders they came from, which are made if gone. */
fun Repository.putBack(ids: Set<Int>, receiving: Set<Int> = emptySet()) {
    val run = Rearranging(this, receiving)
    val root = archiveRoot(run.entries)?.id ?: return
    run.each(run.topmost(held(run.entries, ids))) { item ->
        val parent = run.path(item, root).fold(null as Int?) { at, name -> run.folder(at, name) }
        run.put(item, parent)
        run.prune(item.parent, root)
    }
}

/** Deletes an archived item, which goes to the recycle bin as any other. */
fun Repository.deleteArchived(id: Int, receiving: Set<Int> = emptySet()) {
    val run = Rearranging(this, receiving)
    val root = archiveRoot(run.entries)?.id ?: return
    val item = held(run.entries, setOf(id)).firstOrNull()?.let(run::entry) ?: return
    run.delete(item)
    run.prune(item.parent, root)
}

/** The demonstration's files, as a drive to move them on. */
class MemoryDrive(entries: List<Entry>, private val newId: () -> Int) : Repository {
    private var list = entries
    override val drives: List<Drive> get() = emptyList()
    override val entries: List<Entry> get() = list

    override fun createFolder(parent: Int?, name: String) {
        list = list + Entry(newId(), name, parent, true, 0, LocalDate.now(), true)
    }

    override fun move(id: Int, parent: Int?, name: String) {
        list = list.map { if (it.id == id) it.copy(parent = parent, name = name) else it }
    }

    override fun delete(id: Int) {
        list = list.filterNot { it.id == id }
    }

    override fun deleteFolder(id: Int) {
        val gone = under(list, setOf(id))
        list = list.filterNot { it.id in gone }
    }
}

/** The "Archived" screen, open on its top or on a folder inside. */
data class ArchiveView(val folder: Int? = null)

/** Archives [ids] and leaves the folder or file that went. */
fun AppModel.archive(ids: Set<Int>) {
    if (state.readOnly) return
    val taken = archiveTaken(state.entries)
    val gone = under(state.entries, ids)
    update { now ->
        if (taken) return@update now.copy(selected = emptySet(), archiveTaken = true)
        val above = generateSequence(now.folderId) { at -> now.entries.find { it.id == at }?.parent }
        now.copy(
            selected = emptySet(),
            folderId = above.firstOrNull { it !in gone },
            fileId = now.fileId?.takeIf { it !in gone },
            fromGallery = false,
        )
    }
    if (!taken) rearrange { receiving -> archive(ids, receiving) }
}

fun AppModel.keepArchiveNote() = update { it.copy(archiveTaken = false) }

fun AppModel.openArchive(folder: Int? = null) =
    update { it.copy(archive = ArchiveView(folder), fileId = null, selected = emptySet()) }

/** Back: closes the open file, then goes up a folder, then leaves the screen. */
fun AppModel.archiveBack() = update { now ->
    if (now.fileId != null) return@update now.copy(fileId = null, saveNote = null, handOutNote = null)
    val view = now.archive?.folder?.let { at ->
        val above = now.entries.find { it.id == at }?.parent
        ArchiveView(above?.takeIf { it != archiveRoot(now.entries)?.id })
    }
    now.copy(archive = view)
}

fun AppModel.putBack(id: Int) {
    update { it.copy(fileId = null) }
    rearrange { receiving -> putBack(setOf(id), receiving) }
}

fun AppModel.deleteArchived(id: Int) {
    update { it.copy(fileId = null) }
    rearrange { receiving -> deleteArchived(id, receiving) }
}
