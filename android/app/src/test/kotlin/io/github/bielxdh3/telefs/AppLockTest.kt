package io.github.bielxdh3.telefs

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class AppLockTest {
    private var time = 0L
    private var screenLock = true
    private val saved = mutableListOf<Boolean>()

    private fun lock(enabled: Boolean = true) = AppLock(enabled, { screenLock }, { time }) { saved += it }

    private fun AppLock.awayFor(millis: Long) {
        stopped()
        time += millis
        started()
    }

    @Test
    fun offItNeverLocks() {
        val lock = lock(false)
        assertFalse(lock.locked)
        lock.awayFor(LOCK_AFTER_MS * 10)
        assertFalse(lock.locked)
    }

    @Test
    fun aColdStartIsLocked() {
        val lock = lock()
        lock.started()
        assertTrue(lock.locked)
    }

    @Test
    fun itLocksOnlyAfterTheTimeInTheBackground() {
        val lock = lock()
        lock.unlocked()
        lock.awayFor(LOCK_AFTER_MS - 1)
        assertFalse(lock.locked)
        lock.awayFor(LOCK_AFTER_MS)
        assertTrue(lock.locked)
    }

    @Test
    fun leavingALockedAppDoesNotOpenIt() {
        val lock = lock()
        lock.awayFor(1)
        assertTrue(lock.locked)
    }

    // Android 10 asks for the screen lock on another screen and answers before the app is back.
    @Test
    fun aSlowAnswerFromTheScreenLockDoesNotLockAgain() {
        val lock = lock()
        lock.stopped()
        time += LOCK_AFTER_MS * 2
        lock.unlocked()
        lock.started()
        assertFalse(lock.locked)
    }

    @Test
    fun aPhoneWithoutAScreenLockIsNotLockedOut() {
        screenLock = false
        assertFalse(lock().locked)
        screenLock = true
        val lock = lock()
        screenLock = false
        lock.started()
        assertFalse(lock.locked)
        assertFalse(lock.canLock)
    }

    // Another activity turned the switch: this one reads it when it is back on screen.
    @Test
    fun comingBackItFollowsTheSavedSwitch() {
        val lock = lock(false)
        lock.stopped()
        time += LOCK_AFTER_MS
        lock.started(true)
        assertTrue(lock.enabled)
        assertTrue(lock.locked)
        lock.started(false)
        assertFalse(lock.locked)
    }

    @Test
    fun theSwitchIsSavedAndDoesNotLockTheOpenApp() {
        val lock = lock(false)
        lock.stopped()
        time += LOCK_AFTER_MS
        lock.set(true)
        lock.started()
        assertTrue(lock.enabled)
        assertFalse(lock.locked)
        lock.awayFor(LOCK_AFTER_MS)
        lock.set(false)
        assertFalse(lock.locked)
        assertEquals(listOf(true, false), saved)
    }
}
