package io.github.bielxdh3.telefs

import java.security.MessageDigest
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
data class PhoneFile(
    val path: String,
    val size: Long,
    val modified: Long,
    val source: String,
    /** The hash of its content when it was queued; empty if it did not read. */
    val hash: String = "",
) {
    val stamp get() = "$size:$modified"
}

fun interface PhoneFolders {
    fun files(tree: String): List<PhoneFile>

    /** Deletes the file whose [PhoneFile.source] this is. */
    fun delete(source: String) = Unit

    /** Every file and folder under [tree]; throws when one of them does not list. */
    fun everything(tree: String): Pair<List<PhoneFile>, List<String>> = files(tree) to emptyList()

    /** The content of the file whose [PhoneFile.source] this is. */
    fun open(source: String): java.io.InputStream = throw java.io.IOException("The file did not open")
}

/** What backup needs to remember across restarts. */
interface BackupStore {
    var folders: List<BackupFolder>

    /** The stamp [path] had when it was last queued, or null. */
    fun sent(folder: BackupFolder, path: String): String?

    fun mark(folder: BackupFolder, path: String, stamp: String)

    /** The drive is gone from this phone: what was chosen for it goes too. */
    fun forget(drive: String) {
        folders = folders.filterNot { it.drive == drive }
    }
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

/** A file written to this recently may still be growing, as a video being recorded is. */
private const val SETTLED_MS = 10_000L

/** Android's media store renames what the gallery deletes, and what an app has not finished saving. */
internal fun passing(path: String) =
    path.split('/').any { it.startsWith(".trashed-") || it.startsWith(".pending-") }

/** The ids of the recycle bin's folder and of all in it. A deleted file keeps its number there. */
fun binned(entries: List<Entry>): Set<Int> {
    val bins = entries.filter { it.parent == null && it.isFolder && it.name.equals(".Trash", ignoreCase = true) }
    return under(entries, bins.mapTo(mutableSetOf()) { it.id })
}

/** Under it the [proof] for a file sent from [path] is kept. No path has a line break. */
fun nodeKey(path: String) = "$path\nnode"

/** What a move needs to delete an original: the drive's file, as it was, and the content sent to it. */
fun proof(node: Entry, hash: String) = "${node.id} ${node.changedMs} $hash"

/** Sends what is new or changed in a chosen folder to "Backup/<folder>" on the drive. */
class Backup(private val phone: PhoneFolders, private val store: BackupStore) {
    /** How many files of the last run did not go. */
    var failed = 0
        private set

    /** Whether the last run could not list the folder: access taken back, card out, folder renamed. */
    var unreadable = false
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
        unreadable = false
        var queued = 0
        val files = runCatching { phone.files(folder.tree) }.onFailure { unreadable = true }.getOrThrow()
        for (file in files) {
            if (!wanted()) break
            if (passing(file.path)) continue
            // With no record the person asked for the folder now; no later run would pick it up.
            if (store !== NoBackups && System.currentTimeMillis() - file.modified in 0 until SETTLED_MS) continue
            val stamp = file.stamp
            val before = store.sent(folder, file.path)
            if (before == stamp) {
                if (folder.move) runCatching { if (held(folder, drive, file)) phone.delete(file.source) }
                continue
            }
            try {
                val earlier = onDrive(folder, drive, file)
                var hash = earlier?.let { hash(file.source) }
                // Only touched: the drive still has this content.
                if (hash != null && hash == earlier) {
                    store.mark(folder, file.path, stamp)
                    continue
                }
                val parts = listOfNotNull(root, folder.name) + file.path.split('/')
                // Archived, it is still on the drive: with the record lost, it is not sent a second time.
                if (before == null && store !== NoBackups && archivedAlready(drive.entries, parts, file.size)) {
                    store.mark(folder, file.path, stamp)
                    continue
                }
                val parent = parts.dropLast(1).fold(into) { at, name -> drive.folder(at, name) }
                val there = drive.entries.filter { it.parent == parent }
                // With no record of it, the same name and size is taken to be this file.
                if (before == null && there.any { !it.isFolder && it.name == parts.last() && it.size == file.size }) {
                    store.mark(folder, file.path, stamp)
                    continue
                }
                val name = freeName(parts.last(), there.map { nameKey(it.name) }.toSet())
                // With no record kept there is no proof to keep, so the file is read only to be sent.
                if (hash == null && store !== NoBackups) hash = hash(file.source)
                drive.add(parent, name, file.copy(hash = hash.orEmpty()))
                // Sent in parts, it is not listed yet, so it stays on the phone.
                val node = drive.entries.find { it.parent == parent && !it.isFolder && it.name == name }
                // Changed while it was being read, the drive may hold neither version.
                val sent = if (node != null && hash != null && hash(file.source) == hash) proof(node, hash) else ""
                store.mark(folder, nodeKey(file.path), sent)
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

    /**
     * Whether the drive provably holds this very content. Only a file this app sent itself can:
     * a match by name, size or date proves nothing.
     */
    private fun held(folder: BackupFolder, drive: BackupDrive, file: PhoneFile): Boolean {
        if (store.sent(folder, nodeKey(file.path)).isNullOrEmpty()) return false
        // Asked first and each time: it brings in what other devices did to the drive's file.
        if (!drive.upToDate()) return false
        val sent = onDrive(folder, drive, file) ?: return false
        return hash(file.source) == sent
    }

    /** The hash of what was sent from this path, while the drive's file it became is still as it was. */
    private fun onDrive(folder: BackupFolder, drive: BackupDrive, file: PhoneFile): String? {
        val (id, changed, hash) = store.sent(folder, nodeKey(file.path))?.split(' ')?.takeIf { it.size == 3 }
            ?: return null
        val there = drive.entries
        // shortcut: an edit on the drive shows by size or time; the node's content version would be exact.
        val node = there.find { "${it.id}" == id && !it.isFolder } ?: return null
        return hash.takeIf { node.size == file.size && "${node.changedMs}" == changed && node.id !in binned(there) }
    }

    private fun hash(source: String): String? = runCatching {
        val digest = MessageDigest.getInstance("SHA-256")
        val buffer = ByteArray(1 shl 16)
        phone.open(source).use {
            while (true) {
                val read = it.read(buffer)
                if (read < 0) break
                digest.update(buffer, 0, read)
            }
        }
        digest.digest().joinToString("") { "%02x".format(it) }
    }.getOrNull()

    /** The folder [name] in [parent], made if it is not there. A file of that name is left alone. */
    private fun BackupDrive.folder(parent: Int?, name: String): Int {
        val there = entries.filter { it.parent == parent }
        // A phone folder named like the archive does not go into it.
        val archive = archiveRoot(entries)?.id
        there.find { it.isFolder && it.id != archive && nameKey(it.name) == nameKey(name) }?.let { return it.id }
        val free = freeName(name, there.map { nameKey(it.name) }.toSet())
        createFolder(parent, free)
        return entries.first { it.parent == parent && it.isFolder && it.name == free }.id
    }
}
