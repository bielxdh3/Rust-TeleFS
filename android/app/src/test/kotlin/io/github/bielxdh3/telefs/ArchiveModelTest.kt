package io.github.bielxdh3.telefs

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** Archive, the "Archived" screen and back, on the demonstration. */
class ArchiveModelTest {
    private val model = AppModel().also {
        it.qrScanned()
        it.openDrive(it.state.drives.first().id)
        it.select(Tab.Files)
    }

    private val state get() = model.state

    private fun id(name: String) = state.entries.single { it.name == name }.id

    private fun shown() = state.visible().map { it.name }

    @Test
    fun theChosenItemsLeaveTheListAndTheSelectionEnds() {
        model.toggleSelect(id("Fotos"))
        model.toggleSelect(id("IMG_2041.jpg"))

        model.archive(state.selected)

        assertEquals(emptySet<Int>(), state.selected)
        assertFalse("Fotos" in shown())
        assertFalse("IMG_2041.jpg" in shown())
        assertFalse(ARCHIVE_FOLDER in shown())
    }

    @Test
    fun theArchivedFolderOnScreenIsLeft() {
        model.open(id("Fotos"))

        model.archive(setOf(id("Fotos")))

        assertEquals(null, state.folderId)
    }

    @Test
    fun aFileOpenedInArchivedGoesBackThereAndThenOut() {
        val file = id("IMG_2041.jpg")
        model.archive(setOf(file))
        model.openArchive()

        model.openFile(file)
        assertTrue(model.back())
        assertEquals(null, state.fileId)
        assertEquals(ArchiveView(), state.archive)

        assertTrue(model.back())
        assertEquals(null, state.archive)
    }

    @Test
    fun backGoesUpInsideTheArchive() {
        val folder = id("Fotos")
        model.archive(setOf(folder))
        model.openArchive()
        model.openArchive(folder)

        model.back()

        assertEquals(ArchiveView(), state.archive)
    }

    @Test
    fun aFilePutBackIsInTheListAgain() {
        val file = id("IMG_2041.jpg")
        model.archive(setOf(file))

        model.putBack(file)

        assertTrue("IMG_2041.jpg" in shown())
    }

    @Test
    fun aFileDeletedFromArchivedIsGone() {
        val file = id("IMG_2041.jpg")
        model.archive(setOf(file))

        model.deleteArchived(file)

        assertTrue(state.entries.none { it.id == file })
    }

    @Test
    fun aFolderOfOnesOwnNamedArchiveIsSaidSoAndNothingMoves() {
        model.createFolder(ARCHIVE_FOLDER)
        model.move(id("IMG_2038.jpg"), id(ARCHIVE_FOLDER))

        model.archive(setOf(id("IMG_2041.jpg")))

        assertTrue(state.archiveTaken)
        assertTrue("IMG_2041.jpg" in shown())
        assertTrue(ARCHIVE_FOLDER in shown())
    }
}
