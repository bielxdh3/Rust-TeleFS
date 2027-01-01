package io.github.bielxdh3.telefs

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.telefs_android_bridge.AndroidSecretStore
import uniffi.telefs_android_bridge.BridgeException
import uniffi.telefs_android_bridge.Cancellation
import uniffi.telefs_android_bridge.DriveKeyStore
import uniffi.telefs_android_bridge.DriveRecord
import uniffi.telefs_android_bridge.DriveRegistry
import uniffi.telefs_android_bridge.NoHandle
import uniffi.telefs_android_bridge.Recovery as Engine

private class Secrets : AndroidSecretStore {
    val entries = mutableMapOf<String, ByteArray>()
    override fun get(key: String) = entries[key]
    override fun put(key: String, value: ByteArray) {
        entries[key] = value
    }
    override fun remove(key: String) {
        entries.remove(key)
    }
}

private class Keys : DriveKeyStore {
    override fun load(driveId: String): ByteArray? = null
    override fun save(driveId: String, blob: ByteArray) = Unit
}

private class Stop : Cancellation(NoHandle) {
    var cancelled = false
    override fun cancel() {
        cancelled = true
    }
    override fun close() = Unit
}

/** The engine's recovery calls, as the repository makes them. */
private class Registry : DriveRegistry(NoHandle) {
    val calls = mutableListOf<String>()
    val stores = mutableSetOf<AndroidSecretStore>()
    var now = Engine(key = true, thisPhone = true, both = false)
    var fails: String? = null
    var newKey: String? = "KEY"
    var posted = true

    /** Runs while a call is out. */
    var during: () -> Unit = {}

    private fun call(text: String, secrets: AndroidSecretStore? = null) {
        calls += text
        secrets?.let { stores += it }
        during()
        fails?.let { throw BridgeException.Failed(it, null) }
    }

    override fun drives() = listOf(DriveRecord("one", "Cofre", 1L, 2L, true))
    override fun forget() = Unit

    override fun recovery(id: String, secrets: AndroidSecretStore, cancel: Cancellation): Engine {
        call("read $id", secrets)
        return now
    }

    override fun holdsHalf(id: String, secrets: AndroidSecretStore): Boolean {
        call("half $id", secrets)
        return true
    }

    override fun newRecoveryKey(
        id: String,
        password: String,
        keyStore: DriveKeyStore,
        secrets: AndroidSecretStore,
        cancel: Cancellation,
    ): String {
        call("key $id $password", secrets)
        return "KEY"
    }

    override fun trustThisPhone(
        id: String,
        password: String,
        on: Boolean,
        keyStore: DriveKeyStore,
        secrets: AndroidSecretStore,
        cancel: Cancellation,
    ) = call("trust $id $password $on", secrets)

    override fun requireBoth(
        id: String,
        password: String,
        on: Boolean,
        keyStore: DriveKeyStore,
        secrets: AndroidSecretStore,
        cancel: Cancellation,
    ): String? {
        call("both $id $password $on", secrets)
        return newKey
    }

    override fun removeRecoveryKey(id: String, password: String, keyStore: DriveKeyStore, cancel: Cancellation) =
        call("remove $id $password")

    override fun recover(
        id: String,
        key: String?,
        newPassword: String,
        keyStore: DriveKeyStore,
        secrets: AndroidSecretStore,
        cancel: Cancellation,
    ): Boolean {
        call("recover $id $key $newPassword", secrets)
        return posted
    }
}

class BridgeRecoveryTest {
    private val registry = Registry()
    private val secrets = Secrets()
    private val remembered = Secrets()
    private val passwords = RememberedPasswords(remembered, { false }, {})
    private val stop = Stop()

    private fun connect() =
        BridgeRepository(registry, Keys(), passwords, recoverySecrets = secrets, cancellations = { stop })

    private val repository = connect()

    private fun unseen() = repository.recovery(1).unseen

    @Test
    fun recoveryIsOfferedAndReadFromTheEngine() {
        assertTrue(repository.recoversPasswords)
        assertEquals(Recovery(key = true, thisPhone = true), repository.recovery(1))
        assertEquals(setOf<AndroidSecretStore>(secrets), registry.stores)
    }

    @Test
    fun whetherThePhoneHoldsHalfIsAskedOfTheEngine() {
        assertTrue(repository.holdsRecoveryHalf(1))
        assertEquals(listOf("half one"), registry.calls)
        assertEquals(setOf<AndroidSecretStore>(secrets), registry.stores)
    }

    @Test
    fun everySetUpCallReachesTheEngineWithTheDriveAndItsOwnSecrets() {
        assertEquals("KEY", repository.newRecoveryKey(1, "pw"))
        repository.trustThisPhone(1, "pw", true)
        assertEquals("KEY", repository.requireBoth(1, "pw", true))
        repository.removeRecoveryKey(1, "pw")
        assertTrue(repository.recover(1, "typed", "novasenha"))

        assertEquals(
            listOf("key one pw", "trust one pw true", "both one pw true", "remove one pw", "recover one typed novasenha"),
            registry.calls,
        )
        assertEquals(setOf<AndroidSecretStore>(secrets), registry.stores)
    }

    @Test
    fun aKeyNotConfirmedIsStillUnseenAfterTheAppDies() {
        repository.newRecoveryKey(1, "pw")

        assertTrue(connect().recovery(1).unseen)
        repository.confirmRecoveryKey(1)
        assertFalse(unseen())
    }

    @Test
    fun theMarkIsThereBeforeTheEngineIsAsked() {
        var marked = false
        registry.during = { marked = secrets.entries.isNotEmpty() }

        repository.requireBoth(1, "pw", false)

        assertTrue(marked)
        registry.during = {}
        assertTrue(unseen())
    }

    @Test
    fun aRefusedSetUpLeavesNothingUnseen() {
        registry.fails = "bad_password"
        assertThrows(BridgeException.Failed::class.java) { repository.newRecoveryKey(1, "no") }
        registry.fails = null

        assertFalse(unseen())
    }

    // The channel may have the new key by then.
    @Test
    fun aSetUpCutByTheNetworkStaysUnseen() {
        registry.fails = "network_transient"
        assertThrows(BridgeException.Failed::class.java) { repository.newRecoveryKey(1, "pw") }
        registry.fails = null

        assertTrue(unseen())
    }

    @Test
    fun requiringBothWithTheAnswerLostStaysUnseenAfterTheAppDies() {
        registry.fails = "network_transient"
        assertThrows(BridgeException.Failed::class.java) { repository.requireBoth(1, "pw", true) }
        registry.fails = null

        assertTrue(connect().recovery(1).unseen)
    }

    @Test
    fun requiringWhatIsAlreadyRequiredMarksNothing() {
        registry.newKey = null

        assertEquals(null, repository.requireBoth(1, "pw", true))

        assertFalse(unseen())
    }

    @Test
    fun aRememberedPasswordFollowsTheRecoveredOneEvenWhenOnlyThePhoneHasIt() {
        passwords.put("one", "antiga")
        registry.posted = false

        assertFalse(repository.recover(1, null, "novasenha"))

        assertEquals("novasenha", passwords.get("one"))
    }

    // On a drive a PC publishes, opening with the old one would take the channel's key back over the
    // new one. The app may die, or the engine fail, after the new one was saved.
    @Test
    fun theOldRememberedPasswordIsGoneBeforeTheEngineIsAsked() {
        passwords.put("one", "antiga")
        var held: String? = "not asked"
        registry.during = { held = passwords.get("one") }
        registry.fails = "internal"

        assertThrows(BridgeException.Failed::class.java) { repository.recover(1, null, "novasenha") }

        assertEquals(null, held)
        assertEquals(null, passwords.get("one"))
    }

    @Test
    fun aPasswordRecoveredAfterSigningOutIsNotRemembered() {
        registry.during = repository::forget

        repository.recover(1, null, "novasenha")

        assertEquals(emptyMap<String, ByteArray>(), remembered.entries)
    }

    @Test
    fun cancellingStopsTheCallThatIsOut() {
        registry.during = repository::cancelRecovery

        repository.newRecoveryKey(1, "pw")

        assertTrue(stop.cancelled)
    }
}
