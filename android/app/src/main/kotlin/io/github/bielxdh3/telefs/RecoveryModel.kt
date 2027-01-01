package io.github.bielxdh3.telefs

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.telefs_android_bridge.BridgeException

enum class RecoveryNote { WrongPassword, MissingKey, WrongKey, Failed }

/**
 * What the screens of password recovery show. A new recovery key is held here only: not in [AppState],
 * the saved state or any log.
 */
class RecoveryModel(
    private val repository: Repository,
    private val scope: CoroutineScope,
    private val io: CoroutineDispatcher,
) {
    val supported get() = repository.recoversPasswords

    private var known by mutableStateOf<Pair<Int, Recovery>?>(null)

    /** The new key, until the person says it was written down. */
    var key by mutableStateOf<String?>(null)
        private set
    var note by mutableStateOf<RecoveryNote?>(null)
        private set
    var busy by mutableStateOf(false)
        private set

    // Signing out drops whatever is still on its way.
    private var session = 0

    /** Null until read. */
    fun of(drive: Int) = known?.takeIf { it.first == drive }?.second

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
        result.onSuccess { known = drive to it }
    }

    private fun wrongSecret(failure: Throwable) = (failure as? BridgeException.Failed)?.code == "bad_password"

    /** [act] answers with a new key when there is one to show. */
    private fun change(drive: Int, act: () -> String?) {
        if (busy) return
        busy = true
        note = null
        ask(act) { result ->
            busy = false
            result.fold(
                { made -> if (made != null) key = made },
                { note = if (wrongSecret(it)) RecoveryNote.WrongPassword else RecoveryNote.Failed },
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
            note = RecoveryNote.MissingKey
            return
        }
        busy = true
        note = null
        ask({ repository.recover(drive, given, newPassword); Unit }) { result ->
            busy = false
            result.fold(
                { done() },
                { note = if (given != null && wrongSecret(it)) RecoveryNote.WrongKey else RecoveryNote.Failed },
            )
        }
    }

    fun cancel() = Unit

    fun written() {
        key = null
    }

    fun forgetNote() {
        note = null
    }

    fun clear() {
        session++
        known = null
        key = null
        note = null
        busy = false
    }
}
