package io.github.bielxdh3.telefs

import org.junit.Assert.assertThrows
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class PhoneBackupTest {
    // A removed SD card or an uninstalled provider answers a listing with nothing at all.
    @Test
    fun aFolderThatDoesNotAnswerIsNotTakenForAnEmptyOne() {
        val folders = TreeFolders(RuntimeEnvironment.getApplication())

        assertThrows(java.io.IOException::class.java) { folders.files("content://nobody/tree/card%3ADCIM") }
    }
}
