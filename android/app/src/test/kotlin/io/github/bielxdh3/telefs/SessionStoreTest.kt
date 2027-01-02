package io.github.bielxdh3.telefs

import java.io.File
import javax.crypto.KeyGenerator
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import uniffi.telefs_android_bridge.StoreException

/** The Telegram session on the phone's disk. The Android Keystore's key is not there on the JVM. */
class SessionStoreTest {
    @get:Rule
    val folder = TemporaryFolder()

    private val key = KeyGenerator.getInstance("AES").apply { init(256) }.generateKey()
    private val store by lazy { SessionStore(folder.root) { key } }
    private val secret = "session-bytes-of-the-account".toByteArray()

    private fun written() = folder.root.walk().filter(File::isFile).toList()

    @Test
    fun whatIsPutIsReadBackAndNeverWrittenAsItIs() {
        assertNull(store.get("session"))
        store.put("session", secret)
        assertArrayEquals(secret, SessionStore(folder.root) { key }.get("session"))
        assertFalse(written().any { String(it.readBytes(), Charsets.ISO_8859_1).contains("session-bytes") })
    }

    @Test
    fun removingForgetsIt() {
        store.put("session", secret)
        store.remove("session")
        assertNull(store.get("session"))
        store.remove("session")
    }

    @Test
    fun aChangedFileIsAFailureNotAnEmptyStore() {
        store.put("session", secret)
        val file = written().single()
        file.writeBytes(file.readBytes().also { it[it.lastIndex] = (it.last() + 1).toByte() })
        assertThrows(StoreException::class.java) { store.get("session") }
    }
}
