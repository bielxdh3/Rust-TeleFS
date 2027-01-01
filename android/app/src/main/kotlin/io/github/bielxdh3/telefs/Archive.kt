package io.github.bielxdh3.telefs

/** The top folder that holds what was archived. */
const val ARCHIVE_FOLDER = ".Archive"

/** An empty folder in it, which tells the app's archive from a folder the person named the same. */
const val ARCHIVE_MARK = ".telefs-archive"

/** The archive of the drive [entries] lists, null when it has none. */
fun archiveRoot(entries: List<Entry>): Entry? = null

/** The ids of the archive's folder and of all in it. */
fun archived(entries: List<Entry>): Set<Int> = emptySet()

/** True when the person's own file or folder holds the archive's name. */
fun archiveTaken(entries: List<Entry>) = false

fun Repository.archive(ids: Set<Int>, receiving: Set<Int> = emptySet(), folderIds: () -> Unit = {}) = Unit

fun Repository.putBack(ids: Set<Int>, receiving: Set<Int> = emptySet()) = Unit

fun Repository.deleteArchived(id: Int, receiving: Set<Int> = emptySet()) = Unit

/** The "Archived" screen, open on its top or on a folder inside. */
data class ArchiveView(val folder: Int? = null)

fun AppModel.archive(ids: Set<Int>) = Unit

fun AppModel.openArchive(folder: Int? = null) = Unit

fun AppModel.putBack(id: Int) = Unit

fun AppModel.deleteArchived(id: Int) = Unit
