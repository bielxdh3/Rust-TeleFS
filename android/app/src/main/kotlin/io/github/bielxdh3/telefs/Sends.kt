package io.github.bielxdh3.telefs

/** A file being sent in parts from the original: enough to start it again after a restart. */
data class SavedSend(
    val drive: String,
    val parent: Int?,
    val name: String,
    val size: Long,
    val source: String,
    /** Paused by the person: only they resume it. */
    val paused: Boolean = false,
    /** The file of the same name that goes to the recycle bin once this one is on the drive. */
    val replaces: Int? = null,
    /** Sent by a backup: its folder on the phone and the file's path in it. */
    val tree: String? = null,
    val path: String? = null,
    /** And which version of it: [PhoneFile.stamp] and [PhoneFile.hash]. */
    val stamp: String? = null,
    val hash: String? = null,
    /** It ended in an error: only the person tries it again. One cut off with the process goes on. */
    val stopped: Boolean = false,
)

/** The sends that have not finished, kept across restarts. */
interface SendStore {
    /** Whether adding files also resumes the paused uploads. */
    var resumeOnAdd: Boolean
        get() = false
        set(_) = Unit

    fun load(): List<SavedSend>

    fun save(all: List<SavedSend>)

    /** The source again, as a detached descriptor: whoever takes it closes it. */
    fun open(source: String): Int
}

object NoSends : SendStore {
    override fun load() = emptyList<SavedSend>()

    override fun save(all: List<SavedSend>) = Unit

    override fun open(source: String): Int = throw java.io.IOException("Nothing was kept")
}
