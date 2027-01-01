package io.github.bielxdh3.telefs

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import uniffi.telefs_android_bridge.Cancellation
import uniffi.telefs_android_bridge.Drive as RemoteDrive
import uniffi.telefs_android_bridge.DriveRecord
import uniffi.telefs_android_bridge.DriveRegistry
import uniffi.telefs_android_bridge.NoHandle
import uniffi.telefs_android_bridge.Node
import uniffi.telefs_android_bridge.NodeKind
import uniffi.telefs_android_bridge.VersionItem
import uniffi.telefs_android_bridge.VersionSettings

/** The engine's version calls, as the repository makes them. */
private class VersionDrive : RemoteDrive(NoHandle) {
    val calls = mutableListOf<String>()
    var saved = VersionSettings(true, 7u, 0u, 90u, 1uL shl 30, listOf(4uL, 9uL), listOf("bak", "log"), true)

    override fun versionRules() = saved
    override fun setVersionRules(rules: VersionSettings) {
        saved = rules
    }

    override fun versions(file: ULong): List<VersionItem> {
        calls += "of $file"
        return listOf(VersionItem(12uL, "a.txt", "docs/a.txt", 300uL, 5_000L, -20L))
    }

    override fun allVersions() = listOf(VersionItem(13uL, "b.txt", "b.txt", 1uL, 6_000L, null))

    override fun restoreVersion(version: ULong): Node {
        calls += "restore $version"
        return Node(3uL, 1uL, "a.txt", NodeKind.FILE, 300uL, 0L)
    }

    override fun deleteVersion(version: ULong) {
        calls += "delete $version"
    }
}

private class VersionRegistry(private val drive: VersionDrive) : DriveRegistry(NoHandle) {
    override fun drives() = listOf(DriveRecord("one", "Cofre", 1L, 2L, false))
    override fun open(id: String, cancel: Cancellation): RemoteDrive = drive
}

@RunWith(RobolectricTestRunner::class)
// A real Cancellation: from SDK 33 the bindings use SystemCleaner, which the JVM refuses under Robolectric.
@Config(sdk = [29])
class BridgeVersionsTest {
    private val drive = VersionDrive()
    private val repository = BridgeRepository(VersionRegistry(drive), NoKeys).also { it.open(it.drives[0], null) }

    private val rules = VersionRules(
        on = true, perFile = 7, minutesApart = 0, days = 90, maxBytes = 1L shl 30,
        folders = listOf(4, 9), ignored = setOf("bak", "log"), countRenames = true,
    )

    @Test
    fun theRulesCrossBothWays() {
        assertTrue(repository.keepsVersions)
        assertEquals(rules, repository.versionRules())

        repository.setVersionRules(rules.copy(perFile = 3, maxBytes = null, folders = emptyList()))

        assertEquals(
            VersionSettings(true, 3u, 0u, 90u, null, emptyList(), listOf("bak", "log"), true),
            drive.saved,
        )
    }

    @Test
    fun theListsRestoreAndDeleteReachTheEngine() {
        assertEquals(listOf(Version(12, "a.txt", "docs/a.txt", 300, 5_000, -20)), repository.versions(3))
        assertEquals(listOf(Version(13, "b.txt", "b.txt", 1, 6_000, null)), repository.allVersions())

        // The screen works on a held copy of the open drive.
        val held = repository.held()
        held.restoreVersion(12)
        held.deleteVersion(12)

        assertEquals(listOf("of 3", "restore 12", "delete 12"), drive.calls)
    }
}
