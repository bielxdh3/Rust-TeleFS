package io.github.bielxdh3.telefs

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.telefs_android_bridge.BridgeException

enum class RecoveryNote {
    WrongPassword, MissingKey, WrongKey, MistypedKey, NothingHere, NotSetUp, Damaged, OtherDevice, Uploading, Failed
}

/**
 * What the screens of password recovery show. A new recovery key is held here only: not in [AppState],
 * the saved state or any log.
 */
class RecoveryModel(
    private val repository: Repository,
    private val scope: CoroutineScope,
    private val io: CoroutineDispatcher,
    /** A call about this drive was refused. */
    private val refused: (Int) -> Unit = {},
) {
    val supported get() = repository.recoversPasswords

    private val known = mutableStateMapOf<Int, Recovery>()

    /** The new key, until the person says it was written down. */
    var key by mutableStateOf<String?>(null)
        private set
    private var keyDrive = 0

    /** A new password was set that only this phone has so far. */
    var onlyHere by mutableStateOf(false)
        private set

    // With its drive: an answer that comes after another drive was opened is not that one's.
    private var noted by mutableStateOf<Pair<Int, RecoveryNote>?>(null)
    var busy by mutableStateOf(false)
        private set

    // Signing out drops whatever is still on its way.
    private var session = 0

    /** Null until read. */
    fun of(drive: Int) = known[drive]

    fun note(drive: Int) = noted?.takeIf { it.first == drive }?.second

    private fun <T> ask(work: () -> T, done: (Result<T>) -> Unit) {
        val mine = session
        scope.launch {
            val result = try {
                Result.success(withContext(io) { work() })
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (failure: Exception) {
                Result.failure(failure)
            }
            if (mine == session) done(result)
        }
    }

    fun read(drive: Int) = ask({ repository.recovery(drive) }) { result ->
        result.fold(
            { known[drive] = it },
            // Said only with nothing to show: after a change, a failed second look is not the change failing.
            { if (of(drive) == null && note(drive) == null) say(drive, it, RecoveryNote.Failed) },
        )
    }

    private fun say(drive: Int, failure: Throwable, badPassword: RecoveryNote) {
        val note = when ((failure as? BridgeException.Failed)?.code) {
            // The person asked for it.
            "cancelled" -> return
            "bad_password" -> badPassword
            "invalid_name" -> RecoveryNote.MistypedKey
            "key_unavailable" -> RecoveryNote.NothingHere
            "not_found" -> RecoveryNote.NotSetUp
            "integrity" -> RecoveryNote.Damaged
            "read_only" -> RecoveryNote.OtherDevice
            "wrong_state" -> RecoveryNote.Uploading
            else -> RecoveryNote.Failed
        }
        noted = drive to note
        refused(drive)
    }

    /** [act] answers with a new key when there is one to show. */
    private fun change(drive: Int, act: () -> String?) {
        if (busy) return
        busy = true
        noted = null
        ask(act) { result ->
            busy = false
            result.fold(
                { made ->
                    if (made != null) {
                        keyDrive = drive
                        key = made
                    }
                },
                { say(drive, it, RecoveryNote.WrongPassword) },
            )
            read(drive)
        }
    }

    fun newKey(drive: Int, password: String) = change(drive) { repository.newRecoveryKey(drive, password) }

    fun removeKey(drive: Int, password: String) = change(drive) {
        repository.removeRecoveryKey(drive, password)
        null
    }

    fun trustThisPhone(drive: Int, password: String, on: Boolean) = change(drive) {
        repository.trustThisPhone(drive, password, on)
        null
    }

    fun requireBoth(drive: Int, password: String, on: Boolean) =
        change(drive) { repository.requireBoth(drive, password, on) }

    fun recover(drive: Int, typed: String, newPassword: String, done: () -> Unit) {
        val now = of(drive) ?: return
        if (busy) return
        val given = typed.trim().takeIf { now.key && it.isNotEmpty() }
        if (given == null && now.key && (now.both || !now.thisPhone)) {
            noted = drive to RecoveryNote.MissingKey
            return
        }
        busy = true
        noted = null
        ask({ repository.recover(drive, given, newPassword) }) { result ->
            busy = false
            result.fold(
                { posted ->
                    onlyHere = !posted
                    done()
                },
                { say(drive, it, if (given != null) RecoveryNote.WrongKey else RecoveryNote.Failed) },
            )
        }
    }

    fun cancel() = repository.cancelRecovery()

    fun written() {
        key = null
        val drive = keyDrive
        // Not marked as seen, it is only asked for again.
        ask({ repository.confirmRecoveryKey(drive) }) { read(drive) }
    }

    fun onlyHereSeen() {
        onlyHere = false
    }

    fun forgetNote() {
        noted = null
    }

    fun clear() {
        cancel()
        session++
        known.clear()
        key = null
        noted = null
        onlyHere = false
        busy = false
    }
}
