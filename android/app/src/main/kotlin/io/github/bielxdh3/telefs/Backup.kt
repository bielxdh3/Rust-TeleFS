package io.github.bielxdh3.telefs

import kotlinx.coroutines.CancellationException

/** A folder of the phone chosen for backup, onto one drive. */
data class BackupFolder(
    val drive: String,
    val tree: String,
    val name: String,
    /** Delete from the phone what the drive has confirmed; otherwise the phone keeps everything. */
    val move: Boolean = false,
)

/** A file in a chosen folder: [path] is relative to it, with "/" between folders. */
data class PhoneFile(val path: String, val size: Long, val modified: Long, val source: String)

fun interface PhoneFolders {
    fun files(tree: String): List<PhoneFile>

    /** Deletes the file whose [PhoneFile.source] this is. */
    fun delete(source: String) = Unit

    /** The content of the file whose [PhoneFile.source] this is. */
    fun open(source: String): java.io.InputStream = throw java.io.IOException("The file did not open")
}

/** What backup needs to remember across restarts. */
interface BackupStore {
    var folders: List<BackupFolder>

    /** The stamp [path] had when it was last queued, or null. */
    fun sent(folder: BackupFolder, path: String): String?

    fun mark(folder: BackupFolder, path: String, stamp: String)
}

/** Nothing chosen: backup is off. */
object NoBackups : BackupStore {
    override var folders: List<BackupFolder>
        get() = emptyList()
        set(_) = Unit

    override fun sent(folder: BackupFolder, path: String): String? = null

    override fun mark(folder: BackupFolder, path: String, stamp: String) = Unit
}

/** The drive as backup sees it: it can add, and has no way to delete or replace. */
interface BackupDrive {
    val entries: List<Entry>

    fun createFolder(parent: Int?, name: String)

    /** Whether all that was put on the drive is now in its channel. */
    fun upToDate(): Boolean = false

    /** Queues [file] as the new file [name]. */
    suspend fun add(parent: Int?, name: String, file: PhoneFile)
}

private const val ROOT = "Backup"

/** The ids of the recycle bin's folder and of all in it. A deleted file keeps its number there. */
fun binned(entries: List<Entry>): Set<Int> {
    val gone = entries.filter { it.parent == null && it.isFolder && it.name.equals(".Trash", ignoreCase = true) }
        .mapTo(mutableSetOf()) { it.id }
    if (gone.isEmpty()) return gone
    val inside = entries.groupBy { it.parent }
    val walk = ArrayDeque(gone)
    while (walk.isNotEmpty()) {
        for (child in inside[walk.removeFirst()].orEmpty()) if (gone.add(child.id)) walk += child.id
    }
    return gone
}

/** Under it the drive's id for a file sent from [path] is kept. No path has a line break. */
private fun nodeKey(path: String) = "$path\nnode"

/** Sends what is new or changed in a chosen folder to "Backup/<folder>" on the drive. */
class Backup(private val phone: PhoneFolders, private val store: BackupStore) {
    /** How many files of the last run did not go. */
    var failed = 0
        private set

    /**
     * How many files were queued. One that fails is left for the next run.
     * [wanted] is asked before each file: false once the folder is no longer chosen.
     */
    suspend fun run(
        folder: BackupFolder,
        drive: BackupDrive,
        /** Where the folder goes: under [root] in this folder of the drive. */
        into: Int? = null,
        root: String? = ROOT,
        wanted: () -> Boolean = { true },
    ): Int {
        failed = 0
        var queued = 0
        // Asked at most once, and only if something could be deleted.
        val safe by lazy { drive.upToDate() }
        for (file in phone.files(folder.tree)) {
            if (!wanted()) break
            val stamp = "${file.size}:${file.modified}"
            val before = store.sent(folder, file.path)
            if (before == stamp) {
                // Only a file this app sent itself is deleted: a match by name and size proves nothing.
                val node = if (folder.move) store.sent(folder, nodeKey(file.path))?.toIntOrNull() else null
                val there = if (node == null) emptyList() else drive.entries
                if (there.any { it.id == node && !it.isFolder && it.size == file.size } && node !in binned(there) && safe) {
                    runCatching { phone.delete(file.source) }
                }
                continue
            }
            try {
                val parts = listOfNotNull(root, folder.name) + file.path.split('/')
                val parent = parts.dropLast(1).fold(into) { at, name -> drive.folder(at, name) }
                val there = drive.entries.filter { it.parent == parent }
                // With no record of it, the same name and size is taken to be this file.
                if (before == null && there.any { !it.isFolder && it.name == parts.last() && it.size == file.size }) {
                    store.mark(folder, file.path, stamp)
                    continue
                }
                val name = freeName(parts.last(), there.map { it.name.lowercase() }.toSet())
                drive.add(parent, name, file)
                // Sent in parts, it is not listed yet, so it stays on the phone.
                val node = drive.entries.find { it.parent == parent && !it.isFolder && it.name == name }?.id
                store.mark(folder, nodeKey(file.path), node?.toString().orEmpty())
                store.mark(folder, file.path, stamp)
                queued++
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (_: Exception) {
                // Not marked: the next run tries it again.
                failed++
            }
        }
        return queued
    }

    /** The folder [name] in [parent], made if it is not there. A file of that name is left alone. */
    private fun BackupDrive.folder(parent: Int?, name: String): Int {
        val there = entries.filter { it.parent == parent }
        there.find { it.isFolder && it.name.equals(name, ignoreCase = true) }?.let { return it.id }
        val free = freeName(name, there.map { it.name.lowercase() }.toSet())
        createFolder(parent, free)
        return entries.first { it.parent == parent && it.isFolder && it.name == free }.id
    }
}
