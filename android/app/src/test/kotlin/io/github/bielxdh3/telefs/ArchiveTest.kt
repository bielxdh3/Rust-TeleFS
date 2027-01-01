package io.github.bielxdh3.telefs

import java.io.IOException
import java.time.LocalDate
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

/** A drive that refuses what the real one does: a taken name, and deleting a folder that has something in it. */
private class Disk : Repository {
    override val drives = listOf(Drive(1, "TeleFS"))
    private val all = mutableListOf<Entry>()
    private var next = 1
    var unmovable = ""
    val deleted = mutableListOf<String>()

    override val entries: List<Entry> get() = all.toList()

    fun put(path: String, folder: Boolean = false): Int {
        var parent: Int? = null
        val names = path.split('/')
        for ((depth, name) in names.withIndex()) {
            val leaf = depth == names.lastIndex
            val there = all.find { it.parent == parent && it.name == name }
            parent = there?.id ?: next++.also {
                all += Entry(it, name, parent, !leaf || folder, if (leaf && !folder) 10 else 0, LocalDate.EPOCH, false)
            }
        }
        return parent!!
    }

    fun path(entry: Entry): String =
        all.find { it.id == entry.parent }?.let { path(it) + "/" + entry.name } ?: entry.name

    fun id(path: String) = all.single { path(it) == path }.id

    /** Every file, and every folder with nothing in it but the marker, as paths. */
    fun tree(): List<String> = all.filter { e -> !e.isFolder || all.none { it.parent == e.id && it.name != ARCHIVE_MARK } }
        .filter { it.name != ARCHIVE_MARK }
        .map { path(it) + if (it.isFolder) "/" else "" }.sorted()

    private fun free(parent: Int?, name: String, but: Int? = null) {
        if (all.any { it.parent == parent && it.id != but && nameKey(it.name) == nameKey(name) }) throw IOException("taken")
    }

    override fun createFolder(parent: Int?, name: String) {
        free(parent, name)
        all += Entry(next++, name, parent, true, 0, LocalDate.EPOCH, false)
    }

    override fun move(id: Int, parent: Int?, name: String) {
        val at = all.indexOfFirst { it.id == id }
        if (all[at].name == unmovable) throw IOException("cut off")
        free(parent, name, id)
        all[at] = all[at].copy(parent = parent, name = name)
    }

    override fun delete(id: Int) {
        if (all.any { it.parent == id }) throw IOException("not empty")
        deleted += path(all.single { it.id == id })
        all.removeAll { it.id == id }
    }

    override fun deleteFolder(id: Int) {
        all.filter { it.parent == id }.forEach { deleteFolder(it.id) }
        delete(id)
    }
}

class ArchiveTest {
    private val disk = Disk()

    @Test
    fun anArchivedFileKeepsItsPathAndIdBelowTheArchive() {
        val file = disk.put("Docs/2026/a.pdf")
        disk.put("Docs/b.pdf")

        disk.archive(setOf(file))

        // The person's own folder stays, even with nothing left in it.
        assertEquals(listOf(".Archive/Docs/2026/a.pdf", "Docs/2026/", "Docs/b.pdf"), disk.tree())
        assertEquals(file, disk.id(".Archive/Docs/2026/a.pdf"))
        assertEquals(disk.id(".Archive"), archiveRoot(disk.entries)?.id)
    }

    @Test
    fun aFolderArchivedTwiceIsMergedAndNothingIsOverwritten() {
        disk.put("Docs/a.pdf")
        disk.put("Docs/old/x.txt")
        disk.archive(setOf(disk.id("Docs")))
        disk.put("Docs/a.pdf")
        disk.put("Docs/old/y.txt")

        disk.archive(setOf(disk.id("Docs")))

        assertEquals(
            listOf(".Archive/Docs/a (2).pdf", ".Archive/Docs/a.pdf", ".Archive/Docs/old/x.txt", ".Archive/Docs/old/y.txt"),
            disk.tree(),
        )
    }

    /** To the drive the Turkish dotted capital and "i" are two names, so two folders. */
    @Test
    fun foldersTheDriveKeepsApartAreNotMergedInTheArchive() {
        val drive = Disk()
        drive.put("images/a.jpg")
        drive.put("\u0130mages/b.jpg")
        drive.archive(setOf(drive.id("images/a.jpg"), drive.id("\u0130mages/b.jpg")))
        assertEquals(
            listOf(".Archive/images/a.jpg", ".Archive/\u0130mages/b.jpg", "images/", "\u0130mages/"),
            drive.tree(),
        )
    }

    @Test
    fun aFileAndAFolderOfOneNameBothFitInTheArchive() {
        disk.put("Docs/notes")
        disk.archive(setOf(disk.id("Docs/notes")))
        disk.put("Docs/notes/inside.txt")

        disk.archive(setOf(disk.id("Docs/notes")))

        assertEquals(listOf(".Archive/Docs/notes", ".Archive/Docs/notes (2)/inside.txt", "Docs/"), disk.tree())
    }

    @Test
    fun aFolderStillReceivingASendStaysWhereItWasAfterAMerge() {
        disk.put("Docs/a.pdf")
        disk.archive(setOf(disk.id("Docs")))
        disk.put("Docs/b.pdf")
        val receiving = disk.id("Docs")

        disk.archive(setOf(receiving), setOf(receiving))

        assertEquals(listOf(".Archive/Docs/a.pdf", ".Archive/Docs/b.pdf", "Docs/"), disk.tree())
        assertEquals(receiving, disk.id("Docs"))
    }

    @Test
    fun aFailureHalfWayLeavesThatFileWhereItWasAndArchivesTheRest() {
        val chosen = listOf("a.pdf", "b.pdf", "c.pdf").map { disk.put(it) }.toSet()
        disk.unmovable = "b.pdf"

        assertThrows(IOException::class.java) { disk.archive(chosen) }

        assertEquals(listOf(".Archive/a.pdf", ".Archive/c.pdf", "b.pdf"), disk.tree())
    }

    @Test
    fun aFolderOfThePersonsOwnNamedArchiveIsNotTakenOver() {
        disk.put(".Archive/mine.txt")
        val file = disk.put("a.pdf")

        assertTrue(archiveTaken(disk.entries))
        assertThrows(IOException::class.java) { disk.archive(setOf(file)) }

        assertEquals(listOf(".Archive/mine.txt", "a.pdf"), disk.tree())
        assertEquals(null, archiveRoot(disk.entries))
    }

    @Test
    fun aFileNamedArchiveIsLeftAloneToo() {
        disk.put(".archive")
        val file = disk.put("a.pdf")

        assertTrue(archiveTaken(disk.entries))
        assertThrows(IOException::class.java) { disk.archive(setOf(file)) }
        assertEquals(listOf(".archive", "a.pdf"), disk.tree())
    }

    @Test
    fun anEmptyFolderOfThatNameBecomesTheArchive() {
        disk.put(".Archive", folder = true)
        val file = disk.put("a.pdf")

        assertFalse(archiveTaken(disk.entries))
        disk.archive(setOf(file))

        assertEquals(listOf(".Archive/a.pdf"), disk.tree())
        assertTrue(archiveRoot(disk.entries) != null)
    }

    @Test
    fun whatIsInTheArchiveOrTheRecycleBinIsNotArchivedAgain() {
        disk.put("a.pdf")
        disk.archive(setOf(disk.id("a.pdf")))
        disk.put(".Trash/gone.pdf")
        val before = disk.tree()

        disk.archive(setOf(disk.id(".Archive/a.pdf"), disk.id(".Archive"), disk.id(".Trash/gone.pdf"), disk.id(".Trash")))

        assertEquals(before, disk.tree())
    }

    @Test
    fun whatIsChosenInsideAChosenFolderGoesWithIt() {
        disk.put("Docs/a.pdf")

        disk.archive(setOf(disk.id("Docs"), disk.id("Docs/a.pdf")))

        assertEquals(listOf(".Archive/Docs/a.pdf"), disk.tree())
    }

    @Test
    fun puttingBackRecreatesMissingFoldersAndDropsTheEmptiedOnes() {
        disk.put("Docs/2026/a.pdf")
        disk.archive(setOf(disk.id("Docs")))

        disk.putBack(setOf(disk.id(".Archive/Docs/2026/a.pdf")))

        assertEquals(listOf(".Archive/", "Docs/2026/a.pdf"), disk.tree())
        assertTrue(archiveRoot(disk.entries) != null)
    }

    @Test
    fun puttingBackNumbersATakenNameAndMergesAFolder() {
        disk.put("Docs/a.pdf")
        disk.archive(setOf(disk.id("Docs")))
        disk.put("Docs/a.pdf")

        disk.putBack(setOf(disk.id(".Archive/Docs")))

        assertEquals(listOf(".Archive/", "Docs/a (2).pdf", "Docs/a.pdf"), disk.tree())
    }

    @Test
    fun deletingFromTheArchiveDeletesThatAloneAndTheShellsLeftBehind() {
        disk.put("Docs/a.pdf")
        disk.put("b.pdf")
        disk.archive(setOf(disk.id("Docs/a.pdf"), disk.id("b.pdf")))

        disk.deleteArchived(disk.id(".Archive/Docs/a.pdf"))

        assertEquals(listOf(".Archive/b.pdf", "Docs/"), disk.tree())
        assertTrue(".Archive/Docs/a.pdf" in disk.deleted)
    }

    @Test
    fun archivedFilesLeaveTheListsAndComeBackAsTheyWere() {
        val file = disk.put("Docs/trip.jpg")
        disk.put("Docs/kept.jpg")
        disk.archive(setOf(file))
        val state = AppState(entries = disk.entries, stars = listOf(file), opened = listOf(file to LocalDate.EPOCH))

        assertEquals(listOf("Docs"), state.visible().map { it.name })
        assertEquals(emptyList<Entry>(), state.copy(query = "trip").visible())
        assertEquals(listOf("kept.jpg"), state.gallery(Category.All).map { it.name })
        assertEquals(listOf("Docs" to 1), state.albums().map { it.first.name to it.second })
        assertEquals(emptyList<Entry>(), state.favorites())
        assertEquals(listOf("kept.jpg"), state.recent().map { it.entry.name })

        disk.putBack(setOf(file))

        assertEquals(listOf(file), state.copy(entries = disk.entries).favorites().map { it.id })
    }

    @Test
    fun aFolderOfThePersonsOwnNamedArchiveStaysInTheLists() {
        disk.put(".Archive/mine.txt")
        disk.put("Docs/.Archive/other.txt")
        val state = AppState(entries = disk.entries)

        assertEquals(listOf(".Archive", "Docs"), state.visible().map { it.name }.sorted())
        assertEquals(listOf("other.txt"), state.copy(query = "other").visible().map { it.name })
        assertEquals(listOf("mine.txt"), state.copy(query = "mine").visible().map { it.name })
    }

    @Test
    fun aKeptFolderThatWasArchivedKeepsItsFiles() {
        disk.put("Docs/a.pdf")
        val folder = disk.id("Docs")
        disk.archive(setOf(folder))

        assertEquals(listOf("a.pdf"), AppState(entries = disk.entries).filesIn(folder).map { it.name })
    }
}
