package io.github.bielxdh3.telefs

import java.time.LocalDate
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/** The first tab: how much the drive holds, what was starred and what was used lately. */
class HomeTest {
    private val marks = MemoryMarks()

    private fun model() = AppModel(marks = marks).apply {
        qrScanned()
        openDrive(state.drives.first().id)
    }

    private fun AppModel.named(name: String) = state.entries.first { it.name == name }.id

    @Test
    fun usedIsSplitIntoPhotosVideosAndOthers() {
        val state = model().state
        val used = state.used()
        val files = state.entries.filter { !it.isFolder }
        assertEquals(files.sumOf { it.size }, used.total)
        assertEquals(files.filter { fileKind(it.name) == FileKind.Image }.sumOf { it.size }, used.photos)
        assertEquals(0L, used.videos)
        assertEquals(used.total - used.photos, used.others)
    }

    @Test
    fun aStarStaysAfterTheAppStartsAgainAndCanBeTakenOff() {
        val first = model()
        val folder = first.named("Documentos")
        val file = first.named("Comprovante.pdf")
        first.toggleStar(folder)
        first.toggleStar(file)
        assertEquals(listOf(folder, file), model().state.favorites().map { it.id })
        val again = model()
        again.toggleStar(folder)
        assertEquals(listOf(file), model().state.favorites().map { it.id })
    }

    @Test
    fun whatWasOpenedComesFirstAmongTheRecent() {
        val model = model()
        val old = model.named("Comprovante.pdf")
        model.openFile(old)
        val recent = model.state.recent()
        assertEquals(old, recent.first().entry.id)
        assertEquals(LocalDate.now(), recent.first().day)
        assertTrue(recent.first().opened)
        assertEquals(5, recent.size)
        assertEquals("IMG_2041.jpg", recent[1].entry.name)
    }

    @Test
    fun openingFromHomeGoesToTheFileInItsFolder() {
        val model = model()
        model.select(Tab.Home)
        model.openFromHome(model.named("Comprovante.pdf"))
        assertEquals(Tab.Files, model.state.tab)
        assertEquals(model.named("Documentos"), model.state.folderId)
        assertEquals(model.named("Comprovante.pdf"), model.state.fileId)
    }

    @Test
    fun theAppOpensOnHome() {
        assertEquals(Tab.Home, model().state.tab)
    }

    @Test
    fun backLeadsToHomeAndLeavesTheAppFromThere() {
        val model = model()
        model.select(Tab.Files)
        model.open(model.named("Documentos"))
        model.back()
        assertEquals(null, model.state.folderId)
        model.back()
        assertEquals(Tab.Home, model.state.tab)
        assertTrue(!model.canGoBack)
    }
}
