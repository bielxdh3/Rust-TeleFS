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
        assertEquals(listOf("Documentos" to 1, "Fotos" to 12), albums)
    }
}
