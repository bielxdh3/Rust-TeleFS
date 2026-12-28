package io.github.bielxdh3.telefs

import android.content.Intent
import org.robolectric.RuntimeEnvironment
import java.io.File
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
