package io.github.bielxdh3.telefs

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue

/** How long the app may stay in the background before it locks again. */
const val LOCK_AFTER_MS = 30_000L

/**
 * The optional app lock: when the screen must be hidden. [secure] says whether the phone has a screen
 * lock, without which there is nothing to ask for; [now] is a clock that runs while the phone sleeps.
 */
class AppLock(
    enabled: Boolean,
    private val secure: () -> Boolean,
    private val now: () -> Long,
    private val save: (Boolean) -> Unit,
) {
    var enabled by mutableStateOf(enabled)
        private set
    var canLock by mutableStateOf(secure())
        private set
    var locked by mutableStateOf(enabled && canLock)
        private set

    /** When the unlocked app left the screen. */
    private var leftAt: Long? = null

    fun stopped() {
        leftAt = if (locked) null else now()
    }

    /** [stored] is the switch as saved: another activity may have moved it since this one last looked. */
    fun started(stored: Boolean = enabled) {
        enabled = stored
        canLock = secure()
        // Removing the screen lock takes the owner's PIN, and with none left there is nothing to ask.
        if (!canLock || !enabled) locked = false
        else if (enabled && leftAt?.let { now() - it >= LOCK_AFTER_MS } == true) locked = true
        leftAt = null
    }

    fun unlocked() {
        locked = false
        leftAt = null
    }

    fun set(on: Boolean) {
        enabled = on
        save(on)
        unlocked()
    }
}
