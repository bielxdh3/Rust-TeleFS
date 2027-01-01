package io.github.bielxdh3.telefs

import uniffi.telefs_android_bridge.BridgeException

/** What can set a new password for a drive without the old one. */
data class Recovery(val key: Boolean = false, val thisPhone: Boolean = false, val both: Boolean = false)

/** The demonstration's recovery, held in memory. Its passwords are [FakeRepository.DRIVE_PASSWORD] until recovered. */
class FakeRecovery {
    private val set = mutableMapOf<Int, Recovery>()
    private val keys = mutableMapOf<Int, String>()
    private val passwords = mutableMapOf<Int, String>()
    private var made = 0

    fun of(drive: Int) = set[drive] ?: Recovery()

    private fun check(drive: Int, password: String) {
        if (password != (passwords[drive] ?: FakeRepository.DRIVE_PASSWORD)) {
            throw BridgeException.Failed("bad_password", null)
        }
    }

    private fun make(drive: Int): String {
        made++
        return "DEMO-7KQ2-M9XD-4TRB-HW8C-%04d".format(made).also { keys[drive] = it }
    }

    fun newKey(drive: Int, password: String): String {
        check(drive, password)
        set[drive] = of(drive).copy(key = true)
        return make(drive)
    }

    fun trust(drive: Int, password: String, on: Boolean) {
        check(drive, password)
        set[drive] = of(drive).let { it.copy(thisPhone = on, both = it.both && on) }
    }

    fun requireBoth(drive: Int, password: String, on: Boolean): String? {
        check(drive, password)
        set[drive] = of(drive).copy(both = on)
        // A key that has to work together with the phone is another key.
        return if (on) make(drive) else null
    }

    fun removeKey(drive: Int, password: String) {
        check(drive, password)
        keys.remove(drive)
        set[drive] = of(drive).copy(key = false, both = false)
    }

    fun recover(drive: Int, key: String?, newPassword: String) {
        val now = of(drive)
        val byPhone = now.thisPhone && !now.both
        if (key != null || !byPhone) {
            if (key != keys[drive] || key == null) throw BridgeException.Failed("bad_password", null)
        }
        passwords[drive] = newPassword
    }
}
