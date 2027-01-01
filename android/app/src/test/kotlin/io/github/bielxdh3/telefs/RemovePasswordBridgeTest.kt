package io.github.bielxdh3.telefs

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.telefs_android_bridge.AndroidSecretStore
import uniffi.telefs_android_bridge.BridgeException
import uniffi.telefs_android_bridge.Cancellation
import uniffi.telefs_android_bridge.Drive as RemoteDrive
import uniffi.telefs_android_bridge.DriveKeyStore
import uniffi.telefs_android_bridge.DriveRecord
import uniffi.telefs_android_bridge.DriveRegistry
import uniffi.telefs_android_bridge.Node
import uniffi.telefs_android_bridge.NoHandle
import uniffi.telefs_android_bridge.SyncState

private class RemovalStore : AndroidSecretStore {
    val entries = mutableMapOf<String, ByteArray>()
    override fun get(key: String) = entries[key]
    override fun put(key: String, value: ByteArray) {
        entries[key] = value
    }
    override fun remove(key: String) {
        entries.remove(key)
    }
}

private object NoDriveKeys : DriveKeyStore {
    override fun load(driveId: String): ByteArray? = null
    override fun save(driveId: String, blob: ByteArray) = Unit
}

private class Quiet : Cancellation(NoHandle) {
    override fun cancel() = Unit
    override fun close() = Unit
}

private class Opened : RemoteDrive(NoHandle) {
    override fun listChildren(id: ULong, offset: UInt, limit: UInt) = emptyList<Node>()
}

/** One drive with a password, as the engine answers for it. */
private class OneDrive : DriveRegistry(NoHandle) {
    var record = DriveRecord("one", "Cofre", 1L, 2L, true)

    /** The password each open was given, null for none. */
    val opens = mutableListOf<String?>()
    val stores = mutableListOf<AndroidSecretStore>()
    var refusal: String? = null

    /** The password is found removed while it is being opened with. */
    var goneOnOpening = false

    fun lose() {
        record = record.copy(passwordRemoved = true)
    }

    override fun drives() = listOf(record)

    override fun open(id: String, cancel: Cancellation): RemoteDrive {
        opens += null as String?
        return Opened()
    }

    override fun openEncrypted(id: String, password: String, keys: DriveKeyStore, cancel: Cancellation): RemoteDrive {
        if (goneOnOpening) {
            lose()
            throw BridgeException.Failed("wrong_state", null)
        }
        opens += password
        return Opened()
    }

    override fun sync(id: String, cancel: Cancellation) = SyncState.UP_TO_DATE

    override fun removePassword(
        id: String,
        password: String,
        keyStore: DriveKeyStore,
        secrets: AndroidSecretStore,
        cancel: Cancellation,
    ) {
        stores += secrets
        refusal?.let { throw BridgeException.Failed(it, null) }
        lose()
    }
}

/** What the phone keeps to open a drive with, once its password is removed. */
class RemovePasswordBridgeTest {
    private val registry = OneDrive()
    private val secrets = RemovalStore()
    private val remembered = RemovalStore()
    private val passwords = RememberedPasswords(remembered, { false }, {})
    private val repository =
        BridgeRepository(registry, NoDriveKeys, passwords, recoverySecrets = secrets, cancellations = { Quiet() })

    private fun drive() = repository.drives.single()

    private fun openedWithThePassword() {
        repository.open(drive(), "segredo")
        assertEquals(setOf("password:one"), remembered.entries.keys)
    }

    @Test
    fun aRemovedDriveIsListedWithNoPassword() {
        registry.lose()

        assertEquals(Drive(1, "Cofre", encrypted = false, passwordRemoved = true), drive())
    }

    @Test
    fun removingForgetsWhatThePhoneKeptAndOpensTheDriveWithNoPassword() {
        openedWithThePassword()
        secrets.entries["unseen:one"] = byteArrayOf(1)

        repository.removePassword(1, "segredo")

        assertEquals(listOf<AndroidSecretStore>(secrets), registry.stores)
        assertEquals(emptyMap<String, ByteArray>(), remembered.entries)
        assertEquals(emptyMap<String, ByteArray>(), secrets.entries)
        assertEquals(listOf("segredo", null), registry.opens)
    }

    @Test
    fun aRefusedRemovalKeepsThePassword() {
        openedWithThePassword()
        registry.refusal = "bad_password"

        val failure = assertThrows(BridgeException.Failed::class.java) { repository.removePassword(1, "errada") }

        assertEquals("bad_password", failure.code)
        assertEquals(setOf("password:one"), remembered.entries.keys)
    }

    @Test
    fun aRemovedDriveOpensWithoutTheRememberedPassword() {
        openedWithThePassword()
        registry.lose()

        repository.open(drive(), null)

        assertEquals(listOf("segredo", null), registry.opens)
        assertTrue(remembered.entries.isEmpty())
    }

    @Test
    fun aRemovalFoundWhileOpeningOpensWithNoPassword() {
        openedWithThePassword()
        registry.goneOnOpening = true

        repository.open(drive(), null)

        assertEquals(listOf("segredo", null), registry.opens)
        assertTrue(remembered.entries.isEmpty())
    }

    @Test
    fun aSyncThatFindsTheRemovalForgetsThePassword() {
        openedWithThePassword()
        registry.lose()

        assertFalse(repository.sync())

        assertTrue(remembered.entries.isEmpty())
    }

    @Test
    fun otherAppsOpenARemovedDriveWithNoPassword() {
        openedWithThePassword()
        registry.lose()

        DriveDocuments(registry, NoDriveKeys, passwords).children("one/1")

        assertEquals(listOf("segredo", null), registry.opens)
        assertTrue(remembered.entries.isEmpty())
    }
}
