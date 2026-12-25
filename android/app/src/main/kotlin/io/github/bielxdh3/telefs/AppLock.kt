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
    var locked by mutableStateOf(false)
        private set

    fun stopped() {}

    fun started() {}

    fun unlocked() {}

    fun set(on: Boolean) {}
}
