package io.github.bielxdh3.telefs

import org.junit.Assert.assertEquals
import org.junit.Test

/** Search looks through the whole drive, wherever the person is in it. */
class DriveSearchTest {
    private val model = AppModel()

    private fun found() = model.state.visible().map { it.name }

    @Test
    fun aFileInAnotherFolderIsFound() {
        model.qrScanned()
        model.openDrive(model.state.drives.first().id)
        model.open(model.state.entries.first { it.name == "Documentos" }.id)

        model.search("img_2033")

        assertEquals(listOf("IMG_2033.jpg"), found())
        model.search("")
        assertEquals(listOf("Comprovante.pdf"), found())
    }
}
