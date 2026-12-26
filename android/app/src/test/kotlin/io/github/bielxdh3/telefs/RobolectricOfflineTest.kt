package io.github.bielxdh3.telefs

import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

// Robolectric downloading Android while the tests run made CI fail on Maven Central's rate limit.
class RobolectricOfflineTest {
    @Test
    fun robolectricTakesItsAndroidJarsFromGradleNotFromTheNetwork() {
        assertEquals("true", System.getProperty("robolectric.offline"))
        val jars = File(System.getProperty("robolectric.dependency.dir").orEmpty()).list().orEmpty()
        // Android 10 is SDK 29 and Android 15 is SDK 35, the two the tests are configured for.
        for (release in listOf("10", "15")) {
            assertTrue(release, jars.any { it.startsWith("android-all-instrumented-$release-") })
        }
    }
}
