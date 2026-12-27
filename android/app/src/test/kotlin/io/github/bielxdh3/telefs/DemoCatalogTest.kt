package io.github.bielxdh3.telefs

import io.github.bielxdh3.telefs.upload.FakeUploadExecutor
import org.junit.Assert.assertEquals
import org.junit.Test

/** What was changed on a demo drive is still there when it is opened again. */
class DemoCatalogTest {
    private val executor = FakeUploadExecutor { }
    private val model = AppModel(executor = executor)
    private val names get() = model.state.entries.map { it.name }

    private fun id(name: String) = model.state.entries.first { it.name == name }.id

    @Test
    fun reopeningADriveKeepsItsChanges() {
        model.qrScanned()
        val drive = model.state.drives.first().id
        model.openDrive(drive)
        model.createFolder("Nova")
        model.rename(id("IMG_2041.jpg"), "praia.jpg")
        model.deleteFile(id("IMG_2038.jpg"))
        model.addFiles { listOf(PickedFile("nota.txt", 1)) }
        executor.step()
        model.tick()
        val before = names.sorted()
        assertEquals(1, names.count { it == "nota.txt" })

        model.switchDrive()
        model.openDrive(drive)

        assertEquals(before, names.sorted())
    }
}
