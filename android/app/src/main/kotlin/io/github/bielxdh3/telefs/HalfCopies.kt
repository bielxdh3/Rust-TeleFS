package io.github.bielxdh3.telefs

import android.content.Context

/** The files a copy onto a drive was writing, kept so that one the process died in is removed. */
interface HalfCopies {
    fun begin(drive: String, node: Long) = Unit

    fun end(drive: String, node: Long) = Unit

    /** Begun and never ended, by a process that is gone. */
    fun left(drive: String): List<Long> = emptyList()
}

object NoHalfCopies : HalfCopies

class PrefHalfCopies(context: Context) : HalfCopies
