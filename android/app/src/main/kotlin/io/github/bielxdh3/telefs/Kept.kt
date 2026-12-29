package io.github.bielxdh3.telefs

import android.os.ParcelFileDescriptor
import java.io.File
import java.io.IOException

/** The files the person chose to keep on the phone, to open without a connection. */
interface KeptFiles {
    fun has(drive: String, file: Entry): Boolean

    suspend fun keep(drive: String, file: Entry)

    fun drop(drive: String, file: Entry)

    fun clear()
}

/** The demonstration keeps nothing. */
object NoKeptFiles : KeptFiles {
    override fun has(drive: String, file: Entry) = false

    override suspend fun keep(drive: String, file: Entry) = Unit

    override fun drop(drive: String, file: Entry) = Unit

    override fun clear() = Unit
}

/**
 * Copies in [dir], private to the app and left out of backups. [export] writes a file of the open drive.
 * shortcut: a change that keeps both size and day is not noticed; key on a content version once
 * the bridge gives one.
 */
class KeptStore(private val dir: File, private val export: suspend (Int, ParcelFileDescriptor) -> Unit) : KeptFiles {
    fun copy(drive: String, id: Int, size: Long, day: Long) = File(File(dir, drive), "$id-$size-$day")

    private fun copy(drive: String, file: Entry) = copy(drive, file.id, file.size, file.modified.toEpochDay())

    override fun has(drive: String, file: Entry) = copy(drive, file).isFile

    override suspend fun keep(drive: String, file: Entry) {
        val done = copy(drive, file)
        val part = File(done.path + ".part")
        try {
            done.parentFile?.mkdirs()
            val mode = ParcelFileDescriptor.MODE_CREATE or ParcelFileDescriptor.MODE_TRUNCATE or
                ParcelFileDescriptor.MODE_WRITE_ONLY
            ParcelFileDescriptor.open(part, mode).use { export(file.id, it) }
            drop(drive, file, except = part)
            if (!part.renameTo(done)) throw IOException("The copy was not kept")
        } finally {
            part.delete()
        }
    }

    override fun drop(drive: String, file: Entry) = drop(drive, file, except = null)

    /** Every copy of the file, older ones included. */
    private fun drop(drive: String, file: Entry, except: File?) {
        File(dir, drive).listFiles()?.filter { it.name.startsWith("${file.id}-") && it != except }?.forEach { it.delete() }
    }

    override fun clear() {
        dir.deleteRecursively()
    }
}
