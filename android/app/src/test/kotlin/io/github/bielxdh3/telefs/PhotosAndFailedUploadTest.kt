package io.github.bielxdh3.telefs

import io.github.bielxdh3.telefs.upload.FakeUploadExecutor
import java.time.YearMonth
import java.util.Locale
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class PhotosAndFailedUploadTest {
    private val fake = FakeUploadExecutor {}
    private val model = AppModel(executor = fake)
    private val state get() = model.state

    /** A second of the service's sending, then the screen's look at it. */
    private fun second() {
        fake.step()
        model.tick()
    }

    private fun signIn() {
        model.qrScanned()
        model.openDrive(state.drives.first().id)
    }

    private fun openFolder(name: String) = model.open(state.entries.single { it.name == name }.id)

    @Test
    fun onlyAFolderOfPicturesIsDrawnAsAGrid() {
        signIn()
        assertFalse(state.photoGrid)
        openFolder("Documentos")
        assertFalse(state.photoGrid)
        model.back()
        openFolder("Fotos")
        assertTrue(state.photoGrid)
    }

    @Test
    fun aVideoUploadedIntoThePhotosKeepsTheGrid() {
        signIn()
        openFolder("Fotos")
        model.addUpload()
        repeat(1000) { second() }
        assertTrue(state.photoGrid)
    }

    @Test
    fun photosAreGroupedByMonthNewestFirstAndFollowTheSearch() {
        signIn()
        openFolder("Fotos")
        val months = state.photoMonths()
        assertEquals(listOf(YearMonth.of(2026, 12), YearMonth.of(2026, 11)), months.map { it.first })
        val shown = months.flatMap { it.second }
        assertEquals(shown.sortedByDescending { it.modified }, shown)
        assertEquals(state.visible().size, shown.size)
        model.toggleSort()
        assertEquals(shown, state.photoMonths().flatMap { it.second })
        model.search("img_2033")
        assertEquals(listOf("IMG_2033.jpg"), state.photoMonths().flatMap { it.second }.map { it.name })
        model.search("nothing like this")
        assertTrue(state.photoMonths().isEmpty())
    }

    @Test
    fun theMonthHeaderFollowsTheLanguageAndNamesOtherYears() {
        val december = YearMonth.of(2026, 12)
        assertEquals("December", monthLabel(december, Locale.US, 2026))
        assertEquals("Dezembro", monthLabel(december, Locale.forLanguageTag("pt-BR"), 2026))
        assertEquals("December 2026", monthLabel(december, Locale.US, 2027))
        assertEquals("Dezembro de 2026", monthLabel(december, Locale.forLanguageTag("pt-BR"), 2027))
    }

    private fun failOne(): Int {
        signIn()
        model.addUpload()
        second()
        model.loseAccess()
        return state.uploads.single().id
    }

    @Test
    fun losingAccessFailsTheUploadWhichStopsAdvancing() {
        val id = failOne()
        assertEquals(UploadStatus.Failed, state.uploads.single().status)
        val sent = state.uploads.single().sent
        second()
        model.togglePause(id)
        assertEquals(UploadStatus.Failed, state.uploads.single().status)
        assertEquals(sent, state.uploads.single().sent)
    }

    @Test
    fun aFailedUploadDoesNotHoldTheQueue() {
        val id = failOne()
        model.addUpload()
        val next = state.uploads.last().id
        assertEquals(next, state.current?.id)
        second()
        assertTrue(state.uploads.single { it.id == next }.sent > 0)
        assertEquals(UploadStatus.Failed, state.uploads.single { it.id == id }.status)
    }

    @Test
    fun aFailedUploadCanBeRetried() {
        val id = failOne()
        model.retryUpload(id)
        assertEquals(UploadStatus.Queued, state.uploads.single().status)
        repeat(1000) { second() }
        assertEquals(UploadStatus.Done, state.uploads.single().status)
    }

    @Test
    fun aFailedUploadCanBeRemovedAndOnlyAFailedOne() {
        val id = failOne()
        model.addUpload()
        val other = state.uploads.last().id
        model.removeUpload(other)
        assertEquals(2, state.uploads.size)
        model.removeUpload(id)
        assertEquals(listOf(other), state.uploads.map { it.id })
    }

    @Test
    fun theDemoCanLoseAccessWithNothingQueued() {
        signIn()
        model.loseAccess()
        assertEquals(UploadStatus.Failed, state.uploads.single().status)
        assertEquals(Tab.Uploads, state.tab)
    }
}
