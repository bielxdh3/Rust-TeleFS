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

/** How removing a drive's password ended. [Gone]: it had been removed already. */
enum class RemovalNote { Done, Wrong, OnPc, NoPassword, Gone, Newer, Unconfirmed }

/** The codes that say the engine refused; after any other failure the change may have gone through. */
private val REFUSED = setOf("bad_password", "read_only", "wrong_state", "unsupported_schema")

/**
 * What "Remove password" shows. The password is only passed on: never in [AppState], the saved state or a
 * log. [follow] reads the drives again and answers whether the drive has had its password removed.
 */
class RemovePasswordModel(
    private val repository: Repository,
    private val scope: CoroutineScope,
    private val io: CoroutineDispatcher,
    private val follow: (Int) -> Boolean,
) {
    var busy by mutableStateOf(false)
        private set

    // With its drive, as in [RecoveryModel].
    private var noted by mutableStateOf<Pair<Int, RemovalNote>?>(null)

    // Signing out drops whatever is still on its way.
    private var session = 0

    fun note(drive: Int) = noted?.takeIf { it.first == drive }?.second

    fun say(drive: Int, note: RemovalNote) {
        noted = drive to note
    }

    /** [note] was on the screen that is now left: it is said once. */
    fun seen(drive: Int, note: RemovalNote) {
        if (noted == drive to note) noted = null
    }

    fun remove(drive: Int, password: String) {
        if (busy) return
        busy = true
        noted = null
        val mine = session
        scope.launch {
            val code = withContext(io) {
                try {
                    repository.removePassword(drive, password)
                    null
                } catch (cancelled: CancellationException) {
                    throw cancelled
                } catch (failure: Exception) {
                    val code = (failure as? BridgeException.Failed)?.code.orEmpty()
                    // A lost answer: the drive is read again before anything is said.
                    if (code !in REFUSED) runCatching { repository.sync() }
                    code
                }
            }
            if (mine != session) return@launch
            busy = false
            val gone = follow(drive)
            say(
                drive,
                when {
                    code == null -> RemovalNote.Done
                    code == "wrong_state" -> if (gone) RemovalNote.Gone else RemovalNote.NoPassword
                    gone -> RemovalNote.Done
                    code == "bad_password" -> RemovalNote.Wrong
                    code == "read_only" -> RemovalNote.OnPc
                    code == "unsupported_schema" -> RemovalNote.Newer
                    else -> RemovalNote.Unconfirmed
                },
            )
        }
    }

    fun clear() {
        session++
        noted = null
        busy = false
    }
}
