package io.github.bielxdh3.telefs

import kotlin.random.Random

enum class Repeat { Off, All, One }

enum class Sleep { Off, In15, In30, In45, In60, FileEnd }

// Skeleton: no rule yet.
data class PlayQueue(val files: List<Int>, val current: Int, val repeat: Repeat = Repeat.Off, val sleep: Sleep = Sleep.Off) {
    fun next(random: Random): PlayQueue? = null
    fun previous(): PlayQueue? = null
    fun shuffle(on: Boolean, random: Random) = this
    fun cycleRepeat() = this
    fun sleep(choice: Sleep, now: Long) = this
    fun expire(now: Long): PlayQueue? = null
    fun ended(random: Random): Pair<PlayQueue, Boolean> = this to false
    fun keep(live: Set<Int>) = this
}
