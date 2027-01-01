package io.github.bielxdh3.telefs

import uniffi.telefs_android_bridge.BridgeException

/** What can set a new password for a drive without the old one. */
data class Recovery(
    val key: Boolean = false,
    val thisPhone: Boolean = false,
    val both: Boolean = false,
    /** The last key made was never confirmed as written down: nobody may have seen it. */
    val unseen: Boolean = false,
)

/** The demonstration's recovery, held in memory. Its passwords are [FakeRepository.DRIVE_PASSWORD] until recovered. */
class FakeRecovery {
    private val set = mutableMapOf<Int, Recovery>()
    private val keys = mutableMapOf<Int, String>()
    private val passwords = mutableMapOf<Int, String>()
    private var made = 0
    private val unseen = mutableSetOf<Int>()

    /** False: the next recovered password stays on the phone. */
    var reachesChannel = true

    fun of(drive: Int) = (set[drive] ?: Recovery()).copy(unseen = drive in unseen)

    fun confirm(drive: Int) {
        unseen -= drive
    }

    private fun check(drive: Int, password: String) {
        if (password != (passwords[drive] ?: FakeRepository.DRIVE_PASSWORD)) {
            throw BridgeException.Failed("bad_password", null)
        }
    }

    private fun make(drive: Int): String {
        made++
        unseen += drive
        return "DEMO-7KQ2-M9XD-4TRB-HW8C-%04d".format(made).also { keys[drive] = it }
    }

    fun newKey(drive: Int, password: String): String {
        check(drive, password)
        set[drive] = of(drive).copy(key = true)
        return make(drive)
    }

    fun trust(drive: Int, password: String, on: Boolean) {
        check(drive, password)
        // While both are required the phone is part of it, and cannot be taken out by itself.
        if (of(drive).both) {
            if (!on) throw BridgeException.Failed("wrong_state", null)
            return
        }
        set[drive] = of(drive).copy(thisPhone = on)
    }

    fun requireBoth(drive: Int, password: String, on: Boolean): String? {
        check(drive, password)
        if (on == of(drive).both) return null
        set[drive] = Recovery(key = true, thisPhone = true, both = on)
        // Turned on or off, the key is another one.
        return make(drive)
    }

    fun removeKey(drive: Int, password: String) {
        check(drive, password)
        if (of(drive).both) throw BridgeException.Failed("wrong_state", null)
        keys.remove(drive)
        unseen -= drive
        set[drive] = of(drive).copy(key = false)
    }

    fun recover(drive: Int, key: String?, newPassword: String): Boolean {
        val now = of(drive)
        val byPhone = now.thisPhone && !now.both
        if (key != null || !byPhone) {
            if (key != keys[drive] || key == null) throw BridgeException.Failed("bad_password", null)
        }
        passwords[drive] = newPassword
        return reachesChannel
    }
}
