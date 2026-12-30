package io.github.bielxdh3.telefs

import android.os.ParcelFileDescriptor
import java.io.File
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
// A real Cancellation: from SDK 33 the bindings use SystemCleaner, which the JVM refuses under Robolectric.
@Config(sdk = [29])
class KeptExportTest {
    @get:Rule
    val folder = TemporaryFolder()

    @Test
    fun savingACopyKeptOnThePhoneReportsItsProgressAndPauses() {
        val drive = FakeDrive()
        val store = KeptStore(folder.newFolder()) { _, _ -> throw AssertionError("the drive was read") }
        val repository = BridgeRepository(FakeRegistry(drive), NoKeys, kept = store)
        repository.open(repository.create("d"), null)
        drive.createFile(1uL, "a.bin")
        val node = drive.nodes.values.single()
        val bytes = ByteArray(3_000_000) { it.toByte() }
        store.copy("new", node.id.toInt(), node.size.toLong(), node.mtimeMs).apply { parentFile!!.mkdirs() }
            .writeBytes(bytes)
        val saved = File(folder.root, "saved")
        val mode = ParcelFileDescriptor.MODE_CREATE or ParcelFileDescriptor.MODE_WRITE_ONLY
        val steps = mutableListOf<Long>()
        val control = SaveControl { steps += it }
        control.paused.value = true

        ParcelFileDescriptor.open(saved, mode).use { dest ->
            val copy = CoroutineScope(Dispatchers.Unconfined).launch(control) {
                repository.export(node.id.toInt(), dest)
            }
            assertTrue("a paused copy went on to the end", copy.isActive)
            assertTrue(saved.length() < bytes.size)
            control.paused.value = false
            assertTrue(copy.isCompleted)
        }

        assertEquals(bytes.size.toLong(), steps.last())
        assertTrue(bytes.contentEquals(saved.readBytes()))
    }
}
