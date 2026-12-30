package io.github.bielxdh3.telefs

import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import uniffi.telefs_android_bridge.StoreException

/** The wrapped keys of encrypted drives on the phone's disk: without one, its drive does not open. */
class DriveKeysTest {
    @get:Rule
    val folder = TemporaryFolder()

    // Written over in place, a process that dies half way leaves neither the old key nor the new one.
    @Test
    fun aNewKeyReplacesTheOldFileInsteadOfWritingOverIt() {
        val keys = DriveKeys(folder.root)
        keys.save("drive", "the old wrapped key".toByteArray())

        File(folder.root, "drive").inputStream().use { old ->
            keys.save("drive", "new".toByteArray())
            assertEquals("the old wrapped key", old.readBytes().decodeToString())
        }

        assertEquals("new", keys.load("drive")!!.decodeToString())
    }

    // Anything but the bridge's own error crosses back into Rust as a panic.
    @Test
    fun aDiskThatFailsIsTheBridgesStoreError() {
        val keys = DriveKeys(folder.newFile("not a folder"))

        assertThrows(StoreException::class.java) { keys.save("drive", byteArrayOf(1)) }
    }
}
