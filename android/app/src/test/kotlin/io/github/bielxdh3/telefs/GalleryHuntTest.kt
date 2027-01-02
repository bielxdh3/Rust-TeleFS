package io.github.bielxdh3.telefs

import android.graphics.Bitmap
import java.io.ByteArrayOutputStream
import java.time.LocalDate
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

private fun file(id: Int, name: String, parent: Int? = null, changed: Long = 0) =
    Entry(id, name, parent, false, 10, LocalDate.of(2026, 1, 1), false, changedMs = changed)

/** Counts how often a list is read, so that a test of speed does not depend on the machine's. */
private class Counted(private val all: List<Entry>) : AbstractList<Entry>() {
    var reads = 0L
    override val size get() = all.size
    override fun get(index: Int): Entry {
        reads++
        return all[index]
    }
}

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class GalleryHuntTest {
    @Test
    fun searchFindsAccentedNamesTypedWithoutAccentsAndTheOtherWayRound() {
        val state = AppState(
            // The second name is stored decomposed, as some computers write it.
            entries = listOf(file(1, "Relatório.pdf"), file(2, "Relato\u0301rio 2.pdf"), file(3, "AÇÃO.txt")),
        )

        assertEquals(setOf(1, 2), state.copy(query = "relatorio").visible().map { it.id }.toSet())
        assertEquals(setOf(1, 2), state.copy(query = "RELATÓRIO").visible().map { it.id }.toSet())
        assertEquals(listOf(3), state.copy(query = "acao").visible().map { it.id })
    }

    @Test
    fun sortingByNameDoesNotPutAccentedNamesAfterZ() {
        val folder = { id: Int, name: String -> file(id, name).copy(isFolder = true) }
        val state = AppState(
            byName = true,
            entries = listOf(file(1, "zebra.txt"), file(2, "Água.txt"), file(3, "bola.txt")),
        )
        assertEquals(listOf(2, 3, 1), state.visible().map { it.id })

        val albums = AppState(
            entries = listOf(folder(1, "Zoo"), folder(2, "Árvores"), file(3, "a.jpg", 1), file(4, "b.jpg", 2)),
        ).albums()
        assertEquals(listOf("Árvores", "Zoo"), albums.map { it.first.name })
    }

    @Test
    fun theFilesOfAHugeFolderAreFoundWithoutSearchingTheWholeDriveForEachOne() {
        // A big drive: the folder asked for holds little, and the thousands of files of another one
        // come before that other one in the list, as they may on a real drive.
        val entries = Counted(
            (10..2009).map { file(it, "$it.jpg", 2) } +
                listOf(file(1, "Docs"), file(2, "Camera")).map { it.copy(isFolder = true) } +
                file(3, "a.pdf", 1),
        )

        assertEquals(listOf(3), AppState(entries = entries).filesIn(1).map { it.id })

        assertTrue("read ${entries.reads} entries of ${entries.size}", entries.reads < 10L * entries.size)
    }

    private val png = ByteArrayOutputStream().also {
        Bitmap.createBitmap(8, 8, Bitmap.Config.ARGB_8888).compress(Bitmap.CompressFormat.PNG, 100, it)
    }.toByteArray()

    private var asked = 0
    private var answer: () -> ByteArray = { png }
    private var files = listOf(file(1, "a.jpg", changed = 1))

    private val repository = object : Repository by FakeRepository() {
        override val demo = false
        override val entries get() = files
        override suspend fun thumbnail(id: Int): ByteArray {
            asked++
            return answer()
        }
    }

    private val model = AppModel(repository).also {
        it.qrScanned()
        it.openDrive(it.state.drives.first().id)
    }

    private fun shown() = runBlocking { model.thumbnail(1) != null }

    @Test
    fun aFileWithoutAPictureIsNotDownloadedAgainEachTimeItsTileAppears() {
        answer = { "not a picture".toByteArray() }

        assertEquals(false, shown())
        assertEquals(false, shown())

        assertEquals(1, asked)
    }

    @Test
    fun aReadThatFailedIsTriedAgain() {
        answer = { throw java.io.IOException("no network") }
        assertEquals(false, shown())

        answer = { png }
        assertEquals(true, shown())
    }

    @Test
    fun aFileChangedOnTheDriveGetsItsNewPicture() {
        assertEquals(true, shown())

        files = listOf(file(1, "a.jpg", changed = 2))
        model.openDrive(model.state.drives.first().id)
        assertEquals(true, shown())

        assertEquals(2, asked)
    }
}
