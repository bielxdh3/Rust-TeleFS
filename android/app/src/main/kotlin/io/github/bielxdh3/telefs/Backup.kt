package io.github.bielxdh3.telefs

import kotlinx.coroutines.CancellationException

/** A folder of the phone chosen for backup, onto one drive. */
data class BackupFolder(val drive: String, val tree: String, val name: String)

/** A file in a chosen folder: [path] is relative to it, with "/" between folders. */
data class PhoneFile(val path: String, val size: Long, val modified: Long, val source: String)

fun interface PhoneFolders {
    fun files(tree: String): List<PhoneFile>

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

    /** Queues [file] as the new file [name]. */
    suspend fun add(parent: Int?, name: String, file: PhoneFile)
}

private const val ROOT = "Backup"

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
        for (file in phone.files(folder.tree)) {
            if (!wanted()) break
            val stamp = "${file.size}:${file.modified}"
            val before = store.sent(folder, file.path)
            if (before == stamp) continue
            try {
                val parts = listOfNotNull(root, folder.name) + file.path.split('/')
                val parent = parts.dropLast(1).fold(into) { at, name -> drive.folder(at, name) }
                val there = drive.entries.filter { it.parent == parent }
                // With no record of it, the same name and size is taken to be this file.
                if (before == null && there.any { !it.isFolder && it.name == parts.last() && it.size == file.size }) {
                    store.mark(folder, file.path, stamp)
                    continue
                }
                drive.add(parent, freeName(parts.last(), there.map { it.name.lowercase() }.toSet()), file)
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
