package io.github.bielxdh3.telefs

import kotlin.random.Random

enum class Repeat { Off, All, One }

/** When the sleep timer pauses: never, after so many minutes, or at the end of the file. */
enum class Sleep(val minutes: Int = 0) { Off, In15(15), In30(30), In45(45), In60(60), FileEnd }

/** What the player goes through: the rules of the order, shuffle, repeat and the sleep timer. */
data class PlayQueue(
    /** In the order the screen shows. */
    val files: List<Int>,
    val current: Int,
    /** The order played: [files], or a shuffle of them. */
    val order: List<Int> = files,
    val shuffled: Boolean = false,
    val repeat: Repeat = Repeat.Off,
    val sleep: Sleep = Sleep.Off,
    /** When a timer of minutes runs out, in the milliseconds given to [sleep]. */
    private val sleepAt: Long = 0,
) {
    private val at get() = order.indexOf(current)

    val hasNext get() = at < order.lastIndex || repeat == Repeat.All

    val hasPrevious get() = at > 0 || repeat == Repeat.All

    fun next(random: Random): PlayQueue? = when {
        at < order.lastIndex -> copy(current = order[at + 1])
        repeat != Repeat.All -> null
        !shuffled -> copy(current = order.first())
        else -> {
            // A new round, which does not begin with the file just heard.
            val round = files.shuffled(random).let { if (it.size > 1 && it.first() == current) it.drop(1) + current else it }
            copy(order = round, current = round.first())
        }
    }

    fun previous(): PlayQueue? = when {
        at > 0 -> copy(current = order[at - 1])
        repeat == Repeat.All -> copy(current = order.last())
        else -> null
    }

    fun shuffle(on: Boolean, random: Random) =
        copy(shuffled = on, order = if (on) listOf(current) + (files - current).shuffled(random) else files)

    fun cycleRepeat() = copy(repeat = Repeat.entries[(repeat.ordinal + 1) % Repeat.entries.size])

    fun sleep(choice: Sleep, now: Long) = copy(sleep = choice, sleepAt = now + choice.minutes * 60_000L)

    /** The queue with its timer spent when it has run out; null when it has not. */
    fun expire(now: Long): PlayQueue? =
        if (sleep.minutes > 0 && now >= sleepAt) copy(sleep = Sleep.Off) else null

    /** At the end of a file: the queue from here, and whether its current file is to play. */
    fun ended(random: Random): Pair<PlayQueue, Boolean> {
        if (sleep == Sleep.FileEnd) return copy(sleep = Sleep.Off) to false
        if (repeat == Repeat.One) return this to true
        val next = next(random) ?: return this to false
        return next to true
    }

    /** Without what is no longer among [live]; the current file keeps its place in the order. */
    fun keep(live: Set<Int>): PlayQueue {
        fun stays(id: Int) = id == current || id in live
        return copy(files = files.filter(::stays), order = order.filter(::stays))
    }
}

/**
 * The player on screen: its queue, the file whose copy is shown, whether it is to be playing, and
 * whether it was started on an archived file.
 */
data class Playback(val queue: PlayQueue, val loaded: Int, val playing: Boolean = false, val archive: Boolean = false) {
    /** The queue is on a file that is still being fetched, or could not be. */
    val pending get() = queue.current != loaded
}

internal val AUDIO = setOf("mp3", "m4a", "aac", "ogg", "opus", "wav", "flac")
internal val VIDEO = setOf("mp4", "m4v", "mov", "webm", "mkv", "3gp")

/** True for audio, false for video, null for what is not played here. */
private fun audio(name: String): Boolean? {
    val extension = name.substringAfterLast('.', "").lowercase()
    return if (extension in AUDIO) true else if (extension in VIDEO) false else null
}

/** What the player may go through: the archive's files when it plays there, else what the lists show. */
fun AppState.playable(archive: Boolean): Set<Int> =
    if (archive) archived(entries) else live().mapTo(HashSet()) { it.id }

/** The files of [file]'s kind in its folder, in the order the screen shows them. */
fun AppState.queueFor(file: Entry): List<Int> {
    val kind = audio(file.name) ?: return listOf(file.id)
    val archive = file.id in archived(entries)
    val shown = when {
        // As "Archived" lists a folder.
        archive -> entries.filter { it.parent == file.parent }.sortedBy { folded(it.name) }
        photoGrid -> photoMonths().flatMap { it.second }
        else -> visible()
    }
    val playable = playable(archive)
    val ids = shown.filter { !it.isFolder && it.parent == file.parent && it.id in playable && audio(it.name) == kind }.map { it.id }
    // A search typed since then may not show the file itself.
    return if (file.id in ids) ids else listOf(file.id)
}
