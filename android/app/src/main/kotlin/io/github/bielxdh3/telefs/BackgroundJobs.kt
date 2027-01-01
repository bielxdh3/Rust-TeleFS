package io.github.bielxdh3.telefs

import android.content.Context
import java.util.concurrent.CopyOnWriteArrayList

enum class JobKind { Make, Extract, Download }

/** Why a job did not get to its end, other than by the person's own doing or its own failure. */
enum class JobEnd { Closed, TimeUp, NotAllowed }

data class EndedJob(val id: String, val kind: JobKind, val name: String, val how: JobEnd)

/** A job under way, as the service shows it and stops it. */
class RunningJob internal constructor(
    val id: String,
    val kind: JobKind,
    val name: () -> String,
    val percent: () -> Int,
    private val onCancel: () -> Unit,
    private val onStopped: (RunningJob, JobEnd) -> Unit,
) {
    /** The person asked. */
    fun cancel() = onCancel()

    /** Android asked. */
    fun stop(how: JobEnd) = onStopped(this, how)
}

/** The jobs of this process, oldest first. */
object LiveJobs {
    val jobs = CopyOnWriteArrayList<RunningJob>()

    @Volatile
    var changed: () -> Unit = {}
}

interface JobTicket {
    /** The name, when it is only known after the job began. */
    fun named(name: String) = Unit

    /** [how]: why it did not get to its end; null when there is nothing to tell later. */
    fun end(how: JobEnd? = null)
}

/** What keeps the process alive during a long job, and remembers one that was cut off. */
interface JobWatch {
    /** Null: Android does not let it start. */
    fun begin(kind: JobKind, name: () -> String, percent: () -> Int, cancel: () -> Unit): JobTicket?

    /** The jobs that were cut off and not dismissed yet. */
    fun ended(): List<EndedJob> = emptyList()

    fun dismiss() = Unit
}

object NoJobWatch : JobWatch {
    override fun begin(kind: JobKind, name: () -> String, percent: () -> Int, cancel: () -> Unit) = object : JobTicket {
        override fun end(how: JobEnd?) = Unit
    }
}

class PhoneJobs(private val context: Context, private val start: () -> Boolean) : JobWatch {
    override fun begin(kind: JobKind, name: () -> String, percent: () -> Int, cancel: () -> Unit): JobTicket? = null
}
