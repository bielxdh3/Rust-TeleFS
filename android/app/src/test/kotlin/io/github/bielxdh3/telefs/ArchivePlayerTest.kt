package io.github.bielxdh3.telefs

import java.io.File
import java.time.LocalDate
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

/** The player on the "Archived" screen goes through that folder, as anywhere else. */
class ArchivePlayerTest {
    @get:Rule
    val dir = TemporaryFolder()

    private fun entry(id: Int, name: String, parent: Int?, folder: Boolean = false) =
        Entry(id, name, parent, folder, 1, LocalDate.EPOCH, false)

    private var files = listOf(
        entry(1, ARCHIVE_FOLDER, null, folder = true),
        entry(2, ARCHIVE_MARK, 1, folder = true),
        entry(3, "Music", 1, folder = true),
        entry(4, "b.mp3", 3),
        entry(5, "a.mp3", 3),
        entry(6, "c.mp4", 3),
        entry(7, "z.mp3", null),
    )

    private fun playing(file: Int): AppModel {
        val model = AppModel(object : Repository by FakeRepository() {
            override val demo = true
            override val entries get() = files
        })
        model.onShare = { entry -> model.sharing(entry) { File(dir.root, entry.name) } }
        model.qrScanned()
        model.openDrive(model.state.drives.first().id)
        model.openArchive(3)
        model.openFile(file)
        model.openWith()
        return model
    }

    @Test
    fun anArchivedSongPlaysOnThroughItsArchivedFolder() {
        val model = playing(5)
        assertEquals(listOf(5, 4), model.state.playback?.queue?.files)

        model.playNext()
        assertEquals(4, model.state.fileId)
        assertEquals(File(dir.root, "b.mp3"), model.state.viewer)
        assertFalse(model.state.playback!!.pending)
    }

    @Test
    fun aSongOfTheDriveDoesNotPlayOnIntoTheArchive() {
        val model = playing(7)
        assertEquals(listOf(7), model.state.playback?.queue?.files)
    }
}
