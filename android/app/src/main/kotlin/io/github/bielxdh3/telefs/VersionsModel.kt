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

enum class VersionsNote { ReadFailed, SaveFailed, RestoreFailed, Unconfirmed, DeleteFailed }

/** What the screens of earlier versions show. Version ids and rules are each drive's own. */
class VersionsModel(
    private val repository: Repository,
    private val scope: CoroutineScope,
    private val io: CoroutineDispatcher,
    /** The drive on the screen; null while another one is open behind it. */
    private val held: () -> Repository?,
) {
    val supported get() = repository.keepsVersions

    /** Null until read. */
    var rules by mutableStateOf<VersionRules?>(null)
        private set

    /** Null while it is being read. */
    var list by mutableStateOf<List<Version>?>(null)
        private set
    var note by mutableStateOf<VersionsNote?>(null)
        private set

    // Only the last list asked for is shown.
    private var asked = 0

    private fun <T> onDrive(work: Repository.() -> T, done: (Result<T>) -> Unit) {
        scope.launch {
            val drive = held()
            val result = try {
                Result.success(withContext(io) { (drive ?: error("Another drive is open")).work() })
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (failure: Exception) {
                Result.failure(failure)
            }
            done(result)
        }
    }

    fun readRules() {
        rules = null
        note = null
        onDrive({ versionRules() }) { result ->
            result.fold({ rules = it }, { note = VersionsNote.ReadFailed })
        }
    }

    fun save(changed: VersionRules) {
        val before = rules
        rules = changed
        note = null
        onDrive({ setVersionRules(changed) }) { result ->
            result.onFailure {
                rules = before
                note = VersionsNote.SaveFailed
            }
        }
    }

    /** The versions of [file], or all of the drive's. */
    fun read(file: Int?) {
        val mine = ++asked
        list = null
        note = null
        onDrive({ if (file == null) allVersions() else versions(file) }) { result ->
            if (mine != asked) return@onDrive
            result.fold({ list = it }, { note = VersionsNote.ReadFailed })
        }
    }

    fun restore(version: Version, file: Int?, done: () -> Unit) {
        note = null
        onDrive({ restoreVersion(version.id) }) { result ->
            result.fold(
                {
                    done()
                    read(file)
                },
                {
                    // The file has changes that are not confirmed on the drive yet.
                    val unsent = (it as? BridgeException.Failed)?.code == "already_exists"
                    note = if (unsent) VersionsNote.Unconfirmed else VersionsNote.RestoreFailed
                },
            )
        }
    }

    fun delete(version: Version, file: Int?) {
        note = null
        onDrive({ deleteVersion(version.id) }) { result ->
            result.fold({ read(file) }, { note = VersionsNote.DeleteFailed })
        }
    }
}
