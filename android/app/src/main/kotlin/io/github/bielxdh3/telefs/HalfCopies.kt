package io.github.bielxdh3.telefs

import android.content.Context
import uniffi.telefs_android_bridge.BridgeException
import uniffi.telefs_android_bridge.Drive as RemoteDrive
import uniffi.telefs_android_bridge.UploadState

/**
 * The files a copy onto a drive is writing, kept so that one the process died in is removed. Each
 * by its uid: a list restored anew gives the same numbers to other files.
 */
interface HalfCopies {
    fun begin(drive: String, node: String) = Unit

    fun end(drive: String, node: String) = Unit

    /** Begun and never ended, by a process that is gone. */
    fun left(drive: String): List<String> = emptyList()
}

object NoHalfCopies : HalfCopies

/**
 * What this process is writing: opening the drive again must not take it for a leftover. Also the
 * lock that keeps the notes and this in step.
 */
private val writing = mutableSetOf<String>()

class PrefHalfCopies(context: Context) : HalfCopies {
    private val notes = context.getSharedPreferences("half_copies", Context.MODE_PRIVATE)

    private fun key(drive: String, node: String) = "$node/$drive"

    // Written through: the process may die right after.
    override fun begin(drive: String, node: String): Unit = synchronized(writing) {
        writing += key(drive, node)
        notes.edit().putBoolean(key(drive, node), true).commit()
    }

    override fun end(drive: String, node: String): Unit = synchronized(writing) {
        writing -= key(drive, node)
        notes.edit().remove(key(drive, node)).commit()
    }

    override fun left(drive: String) = synchronized(writing) {
        notes.all.keys
            .filter { it.substringAfter('/') == drive && it !in writing }
            .map { it.substringBefore('/') }
    }
}

/**
 * Removes from [drive], just opened, the files a dead process was still writing. A note goes before
 * its file is closed, so each one left is of a file that never was: the core holds it as unverified,
 * and an empty one the queue does not know was never written. One that has been written since stays.
 */
fun HalfCopies.remove(drive: RemoteDrive, key: String) {
    val noted = left(key)
    if (noted.isEmpty()) return
    // Unreadable: they stay noted for the next opening.
    val queue = runCatching { drive.uploads(0).associate { it.id to it.state } }.getOrNull() ?: return
    for (uid in noted) {
        val node = try {
            drive.byUid(uid)
        } catch (failure: Exception) {
            // Not of this list, or not any more: nothing to remove. Else it stays noted.
            if ((failure as? BridgeException.Failed)?.code == "not_found") end(key, uid)
            continue
        }
        val state = queue[node.id]
        val half = state == UploadState.UNVERIFIED || state == null && node.size == 0uL
        if (!half || runCatching { drive.purge(node.id) }.isSuccess) end(key, uid)
    }
}
