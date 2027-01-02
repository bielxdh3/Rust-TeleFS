package io.github.bielxdh3.telefs

import java.io.File
import java.io.IOException
import java.security.MessageDigest
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class AppUpdateTest {
    @get:Rule
    val folder = TemporaryFolder()

    private val apk = "the new app".toByteArray()
    private val hash = MessageDigest.getInstance("SHA-256").digest(apk).joinToString("") { "%02x".format(it) }
    private val sums = "${"1".repeat(64)}  TeleFS-2.1.0-armeabi-v7a.apk\n$hash  TeleFS-2.1.0-arm64-v8a.apk\n"
    private val arm64 = listOf("arm64-v8a", "armeabi-v7a")
    private val latest = "https://github.com/bielxdh3/Rust-TeleFS/releases/latest/download/SHA256SUMS-android.txt"

    @Test
    fun aNewerReleaseOffersTheApkOfThePhonesAbi() {
        val asked = mutableListOf<String>()
        val update = checkUpdate("2.0.0", arm64) { url, _ -> sums.toByteArray().also { asked += url } }
        assertEquals(Update("2.1.0", "TeleFS-2.1.0-arm64-v8a.apk", hash), update)
        assertEquals(listOf(latest), asked)
        assertEquals("TeleFS-2.1.0-armeabi-v7a.apk", newerUpdate(sums, "2.0.0", listOf("armeabi-v7a"))?.apk)
    }

    @Test
    fun versionsAreComparedAsNumbersAndNeverGoBack() {
        assertNull(newerUpdate(sums, "2.1.0", arm64))
        assertNull(newerUpdate(sums, "2.10.0", arm64))
        assertEquals("2.1.0", newerUpdate(sums, "2.0.10", arm64)?.version)
        assertNull(newerUpdate(sums, "2.0.0", listOf("x86_64")))
        assertNull(newerUpdate("<html>not found</html>", "2.0.0", arm64))
    }

    @Test
    fun aBuildThatIsNotAReleaseAsksNothing() {
        assertNull(checkUpdate("2.0.0-dev", arm64) { _, _ -> throw AssertionError("asked") })
    }

    @Test
    fun offlineThereIsNoUpdate() {
        assertNull(checkUpdate("2.0.0", arm64) { _, _ -> throw IOException("offline") })
    }

    @Test
    fun theDownloadComesFromTheTagAndMatchesItsHash() {
        val update = Update("2.1.0", "TeleFS-2.1.0-arm64-v8a.apk", hash)
        val dir = File(folder.root, "updates")
        val file = downloadUpdate(update, dir) { url, _ ->
            assertEquals("https://github.com/bielxdh3/Rust-TeleFS/releases/download/v2.1.0/${update.apk}", url)
            apk
        }
        assertEquals(File(dir, update.apk), file)
        assertArrayEquals(apk, file.readBytes())
    }

    @Test
    fun anApkWithAnotherHashIsNotKept() {
        val dir = File(folder.root, "updates")
        assertThrows(IOException::class.java) {
            downloadUpdate(Update("2.1.0", "TeleFS-2.1.0-arm64-v8a.apk", hash), dir) { _, _ -> "other".toByteArray() }
        }
        assertEquals(emptyList<String>(), dir.list().orEmpty().toList())
    }

    @Test
    fun onlyHttpsToGithubIsFollowed() {
        assertTrue(isGithubUrl(latest))
        assertTrue(isGithubUrl("https://release-assets.githubusercontent.com/a?b=c"))
        for (url in listOf(
            "http://github.com/a",
            "https://github.com.evil.test/a",
            "https://user@github.com/a",
            "https://github.com:8443/a",
            "https://evil.test/github.com",
        )) {
            assertFalse(url, isGithubUrl(url))
        }
    }
}
