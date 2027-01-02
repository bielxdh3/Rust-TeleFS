package io.github.bielxdh3.telefs

import android.content.Intent
import org.robolectric.RuntimeEnvironment
import java.io.File
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

/** A file opens in the app the person uses for its kind, from a copy like the one shared. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class OpenFileTest {
    @Test
    fun openingAsksForACopyAndSaysItIsToBeViewed() {
        val model = AppModel()
        model.qrScanned()
        model.openDrive(model.state.drives.first().id)
        val asked = mutableListOf<String>()
        model.onShare = { asked += it.name }
        model.openFile(model.state.entries.first { !it.isFolder }.id)
        model.openWith()
        assertEquals(listOf(model.state.file!!.name), asked)
        assertTrue(model.viewing)
        model.share()
        assertFalse(model.viewing)
    }

    /** Every kind the gallery lists that Android itself decodes, on a phone with no app for it. */
    @Test
    fun withoutAnotherAppThePhonesOwnPhotoVideoAndAudioKindsOpenHere() {
        val unopened = listOf("heic", "heif", "bmp", "m4v", "mov", "aac", "opus").filterNot { kind ->
            val model = AppModel(scope = CoroutineScope(Dispatchers.Unconfined), io = Dispatchers.Unconfined, copies = Dispatchers.Unconfined)
            model.qrScanned()
            model.openDrive(model.state.drives.first().id)
            model.hasDefaultApp = { false }
            val copy = File(RuntimeEnvironment.getApplication().cacheDir, "IMG.${kind.uppercase()}")
            model.onShare = { file -> model.sharing(file) { copy } }
            model.openFile(model.state.entries.first { !it.isFolder }.id)
            model.openWith()
            model.state.viewer == copy
        }
        assertEquals(emptyList<String>(), unopened)
    }

    @Test
    fun theCopyIsHandedToAViewerWithAReadGrant() {
        val app = RuntimeEnvironment.getApplication()
        val copy = File(app.cacheDir, "shared/one/contract.pdf").apply {
            parentFile!!.mkdirs()
            writeText("x")
        }
        viewCopy(app, copy)
        val started = shadowOf(app).nextStartedActivity
        assertEquals(Intent.ACTION_VIEW, started.action)
        assertTrue(started.flags and Intent.FLAG_GRANT_READ_URI_PERMISSION != 0)
        assertEquals("contract.pdf", started.data!!.lastPathSegment)
    }
}
