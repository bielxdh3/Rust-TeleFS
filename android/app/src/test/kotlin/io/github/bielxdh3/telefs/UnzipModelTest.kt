package io.github.bielxdh3.telefs

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class UnzipModelTest {
    private val drive = TreeDrive()
    private val model = AppModel(repository = drive)
    private val file by lazy { drive.put("photos.zip", null, false) }

    private fun open(vararg names: String) {
        drive.zip = zipFile(*names.map { Raw(it) }.toTypedArray())
        file
        model.qrScanned()
        model.openDrive(1)
    }

    @Test
    fun theFileIsExtractedBesideItAndTheListShowsIt() {
        open("a", "b")
        model.extract(file)
        assertEquals(mapOf("photos/a" to "a", "photos/b" to "b"), drive.files())
        assertEquals(drive.entries.map { it.name }, model.state.entries.map { it.name })
    }

    @Test
    fun signingOutInTheMiddleStopsIt() {
        open("a", "b", "c")
        drive.adding = { if (it == "b") model.signOut() }
        model.extract(file)
        assertEquals(mapOf("photos/a" to "a"), drive.files())
        assertNull(model.unzip.state)
    }

    @Test
    fun goingToAnotherDriveStopsIt() {
        open("a", "b", "c")
        drive.adding = { if (it == "b") model.switchDrive() }
        model.extract(file)
        assertEquals(mapOf("photos/a" to "a"), drive.files())
        assertFalse(model.unzip.running)
        assertEquals(listOf("b", "c"), model.unzip.state!!.left)
    }
}
