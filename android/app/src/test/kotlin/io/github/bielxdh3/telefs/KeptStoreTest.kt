package io.github.bielxdh3.telefs

import java.io.FileOutputStream
import java.nio.file.Files
import java.time.LocalDate
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class KeptStoreTest {
    private val dir = Files.createTempDirectory("kept").toFile()
    private val store = KeptStore(dir) { _, out -> FileOutputStream(out.fileDescriptor).write(1) }

    @Test
    fun aChangeOnTheSameDayWithTheSameSizeIsNotTheCopyKept() = runBlocking {
        val file = Entry(1, "a.txt", null, false, 1, LocalDate.of(2026, 12, 29), false, changedMs = 1_000)
        store.keep("d", file)

        assertTrue(store.has("d", file))
        assertFalse(store.has("d", file.copy(changedMs = 2_000)))
    }
}
