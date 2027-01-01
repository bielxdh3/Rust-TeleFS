package io.github.bielxdh3.telefs

import android.content.Context
import java.util.concurrent.ConcurrentHashMap
import uniffi.telefs_android_bridge.Drive as RemoteDrive
import uniffi.telefs_android_bridge.UploadState

/** The files a copy onto a drive is writing, kept so that one the process died in is removed. */
interface HalfCopies {
    fun begin(drive: String, node: String) = Unit

    fun end(drive: String, node: String) = Unit

    /** Begun and never ended, by a process that is gone. */
    fun left(drive: String): List<String> = emptyList()
}

object NoHalfCopies : HalfCopies

/** What this process is writing: opening the drive again must not take it for a leftover. */
private val writing: MutableSet<String> = ConcurrentHashMap.newKeySet()

class PrefHalfCopies(context: Context) : HalfCopies {
    private val notes = context.getSharedPreferences("half_copies", Context.MODE_PRIVATE)

    private fun key(drive: String, node: String) = "$node/$drive"

    // Written through: the process may die right after.
    override fun begin(drive: String, node: String) {
        writing += key(drive, node)
        notes.edit().putBoolean(key(drive, node), true).commit()
    }

    override fun end(drive: String, node: String) {
        writing -= key(drive, node)
        notes.edit().remove(key(drive, node)).commit()
    }

    override fun left(drive: String) = notes.all.keys
        .filter { it.substringAfter('/') == drive && it !in writing }
        .map { it.substringBefore('/') }
}

/**
 * Removes from [drive], just opened, the files a dead process was still writing. The core holds
 * one that was never closed as unverified, and an empty one the queue does not know was never
 * written; anything else was closed in time and stays.
 */
fun HalfCopies.remove(drive: RemoteDrive, key: String) {
    val nodes = left(key).mapNotNull { it.toLongOrNull() }
    if (nodes.isEmpty()) return
    // Unreadable: they stay noted for the next opening.
    val queue = runCatching { drive.uploads(0).associate { it.id.toLong() to it.state } }.getOrNull() ?: return
    for (node in nodes) {
        val state = queue[node]
        val half = state == UploadState.UNVERIFIED ||
            state == null && runCatching { drive.stat(node.toULong()).size }.getOrNull() == 0uL
        if (!half || runCatching { drive.purge(node.toULong()) }.isSuccess) end(key, "$node")
    }
}
