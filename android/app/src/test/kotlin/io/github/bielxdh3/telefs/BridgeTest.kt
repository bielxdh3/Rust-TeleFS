package io.github.bielxdh3.telefs

import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.telefs_android_bridge.bridgeVersion

class BridgeTest {
    @Test
    fun generatedBindingsCallRust() {
        val version = bridgeVersion()
        assertTrue(version, Regex("""\d+\.\d+\.\d+.*""").matches(version))
    }
}
