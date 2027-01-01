package io.github.bielxdh3.telefs

import android.content.Context
import java.util.UUID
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

/**
 * The jobs on the phone. Each is written down while it runs, so that one the process died in is
 * reported at the next opening. [start] asks for the service that keeps the process alive.
 */
class PhoneJobs(context: Context, private val start: () -> Boolean) : JobWatch {
    // One line per job: why it was cut off (empty while it runs), its kind and its name.
    private val notes = context.getSharedPreferences("jobs", Context.MODE_PRIVATE)

    override fun begin(kind: JobKind, name: () -> String, percent: () -> Int, cancel: () -> Unit): JobTicket? {
        val id = UUID.randomUUID().toString()
        var known = name()
        fun note(how: JobEnd?) =
            notes.edit().putString(id, listOf(how?.name.orEmpty(), kind.name, known).joinToString("\t")).apply()
        note(null)
        val job = RunningJob(id, kind, { known.ifEmpty(name) }, percent, cancel) { stopped, how ->
            if (LiveJobs.jobs.remove(stopped)) {
                known = stopped.name()
                note(how)
                stopped.cancel()
                LiveJobs.changed()
            }
        }
        LiveJobs.jobs += job
        if (!start()) {
            LiveJobs.jobs.remove(job)
            note(JobEnd.NotAllowed)
            return null
        }
        return object : JobTicket {
            override fun named(name: String) {
                known = name
                if (job in LiveJobs.jobs) note(null)
            }

            override fun end(how: JobEnd?) {
                // Not there: Android stopped it, and why is already written.
                if (!LiveJobs.jobs.remove(job)) return
                if (how == null) notes.edit().remove(id).apply() else note(how)
                LiveJobs.changed()
            }
        }
    }

    override fun ended(): List<EndedJob> {
        val live = LiveJobs.jobs.map { it.id }.toSet()
        return notes.all.filterKeys { it !in live }.mapNotNull { (id, line) ->
            val parts = (line as? String)?.split('\t', limit = 3)?.takeIf { it.size == 3 } ?: return@mapNotNull null
            val kind = JobKind.entries.find { it.name == parts[1] } ?: return@mapNotNull null
            val how = JobEnd.entries.find { it.name == parts[0] } ?: JobEnd.Closed
            EndedJob(id, kind, parts[2], how)
        }
    }

    override fun dismiss() {
        val gone = ended()
        notes.edit().apply { gone.forEach { remove(it.id) } }.apply()
    }
}
