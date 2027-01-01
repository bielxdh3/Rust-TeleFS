package io.github.bielxdh3.telefs

import uniffi.telefs_android_bridge.BridgeException

/** A repository whose second drive can lose its password, here or "on another device". */
class Removable(private val fake: FakeRepository = FakeRepository()) : Repository by fake {
    var second = Drive(2, "Cofre", encrypted = true)

    /** What the channel says: true once the password is gone. */
    var removed = false

    /** The code the next call is refused with. */
    var fails: String? = null

    /** The channel took the change, and then the answer was lost or refused. */
    var through = false

    val removals = mutableListOf<String>()
    var syncs = 0

    override val demo get() = false

    override val drives
        get() = listOf(
            Drive(1, "TeleFS"),
            if (removed) second.copy(encrypted = false, passwordRemoved = true) else second,
        )

    private fun answer() {
        if (fails == null || through) removed = true
        fails?.let { throw BridgeException.Failed(it, null) }
    }

    override fun removePassword(drive: Int, password: String) {
        removals += password
        answer()
    }

    override fun encryptDrive(id: Int, password: String) = answer()

    override fun changePassword(id: Int, old: String, password: String) = answer()

    override fun newRecoveryKey(drive: Int, password: String): String {
        answer()
        return "KEY"
    }

    override fun recover(drive: Int, key: String?, newPassword: String): Boolean {
        answer()
        return true
    }

    override fun sync(): Boolean {
        syncs++
        return false
    }
}
