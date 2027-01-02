package io.github.bielxdh3.telefs

import org.junit.Assert.assertEquals
import org.junit.Test

/** The gallery sorts the whole drive by kind; albums are its folders. */
class GalleryTest {
    private val state = AppModel().apply {
        qrScanned()
        openDrive(state.drives.first().id)
    }.state

    @Test
    fun aNameSaysWhichCategoryAFileIsIn() {
        val expected = mapOf(
            "a.JPG" to Category.Photos, "a.heic" to Category.Photos, "a.mkv" to Category.Videos,
            "a.flac" to Category.Audio, "a.pdf" to Category.Documents, "a.apk" to Category.Apps,
            "a.zip" to Category.Archives, "a.epub" to Category.Books, "a.bin" to Category.Other,
            "noextension" to Category.Other,
        )
        assertEquals(expected, expected.keys.associateWith(::category))
    }

    @Test
    fun aCategoryHoldsItsFilesFromEveryFolderNewestFirst() {
        val photos = state.gallery(Category.Photos)
        val expected = state.entries.filter { !it.isFolder && it.name.endsWith(".jpg") }
        assertEquals(expected.sortedByDescending { it.modified }, photos)
        assertEquals(state.entries.count { !it.isFolder }, state.gallery(Category.All).size)
    }

    @Test
    fun albumsAreTheFoldersWithHowManyFilesEachHolds() {
        val albums = state.albums().map { it.first.name to it.second }
        assertEquals(listOf("Documentos" to 1, "Fotos" to 13), albums)
    }

    @Test
    fun whatIsInTheRecycleBinIsNotAmongThePhotosOrTheRecent() {
        fun entry(id: Int, name: String, parent: Int?, folder: Boolean = false) =
            Entry(id, name, parent, folder, 1, java.time.LocalDate.EPOCH, false)
        val state = AppState(
            entries = listOf(
                entry(1, ".Trash", null, folder = true),
                entry(2, "Old", 1, folder = true),
                entry(3, "gone.jpg", 2),
                entry(4, "here.jpg", null),
            ),
            opened = listOf(3 to java.time.LocalDate.EPOCH),
        )

        assertEquals(listOf("here.jpg"), state.gallery(Category.All).map { it.name })
        assertEquals(emptyList<Entry>(), state.albums().map { it.first })
        assertEquals(listOf("here.jpg"), state.recent().map { it.entry.name })
    }

    @Test
    fun aSearchDoesNotFindWhatIsInTheRecycleBin() {
        fun entry(id: Int, name: String, parent: Int?, folder: Boolean = false) =
            Entry(id, name, parent, folder, 1, java.time.LocalDate.EPOCH, false)
        val state = AppState(
            entries = listOf(
                entry(1, ".Trash", null, folder = true),
                entry(2, "gone.jpg", 1),
                entry(3, "here.jpg", null),
            ),
        )

        assertEquals(listOf("here.jpg"), state.copy(query = "jpg").visible().map { it.name })
        // Opened as a folder, the bin still shows what is in it.
        assertEquals(listOf("gone.jpg"), state.copy(folderId = 1).visible().map { it.name })
    }
}
