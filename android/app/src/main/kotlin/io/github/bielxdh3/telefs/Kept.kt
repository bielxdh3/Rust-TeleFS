package io.github.bielxdh3.telefs

import android.os.ParcelFileDescriptor
import java.io.File
import java.io.IOException
import java.io.InputStream
import java.util.zip.GZIPInputStream
import java.util.zip.GZIPOutputStream

/** The files the person chose to keep on the phone, to open without a connection. */
interface KeptFiles {
    fun has(drive: String, file: Entry): Boolean

    suspend fun keep(drive: String, file: Entry)

    fun drop(drive: String, file: Entry)

    fun clear()

    /** The copies of one drive. */
    fun clear(drive: String) = Unit
}

/** The demonstration keeps nothing. */
object NoKeptFiles : KeptFiles {
    override fun has(drive: String, file: Entry) = false

    override suspend fun keep(drive: String, file: Entry) = Unit

    override fun drop(drive: String, file: Entry) = Unit

    override fun clear() = Unit
}

/** Copies in [dir], private to the app and left out of backups. [hold] takes the drive open now. */
class KeptStore(
    private val dir: File,
    private val compress: () -> Boolean = { false },
    private val hold: () -> HeldDrive,
) : KeptFiles {
    /** Named after the size and time of the change, so an edited file is not taken for the old copy. */
    fun copy(drive: String, id: Int, size: Long, changedMs: Long) = File(File(dir, drive), "$id-$size-$changedMs")

    private fun copy(drive: String, file: Entry) = copy(drive, file.id, file.size, file.changedMs)

    private fun packed(plain: File) = File(plain.path + ".gz")

    override fun has(drive: String, file: Entry) = copy(drive, file).let { it.isFile || packed(it).isFile }

    /** The bytes of a kept copy, null when there is none. */
    fun open(drive: String, id: Int, size: Long, changedMs: Long): InputStream? {
        val plain = copy(drive, id, size, changedMs)
        if (plain.isFile) return plain.inputStream()
        val small = packed(plain)
        return if (small.isFile) GZIPInputStream(small.inputStream()) else null
    }

    override suspend fun keep(drive: String, file: Entry) {
        val done = copy(drive, file)
        val part = File(done.path + ".part")
        val small = File(done.path + ".gz.part")
        try {
            done.parentFile?.mkdirs()
            val mode = ParcelFileDescriptor.MODE_CREATE or ParcelFileDescriptor.MODE_TRUNCATE or
                ParcelFileDescriptor.MODE_WRITE_ONLY
            val held = hold()
            // The copy is filed under [drive]: read from another, it would pass for this file.
            if (held.drive != drive) throw IOException("Another drive is open")
            ParcelFileDescriptor.open(part, mode).use { held.exporter.export(file.id, it) }
            val shrunk = compress() && shrinks(part, small)
            val made = if (shrunk) small else part
            drop(drive, file, except = made)
            if (!made.renameTo(if (shrunk) packed(done) else done)) throw IOException("The copy was not kept")
        } finally {
            part.delete()
            small.delete()
        }
    }

    /** Writes [from] compressed into [to]; true only when that saves a tenth or more. */
    private fun shrinks(from: File, to: File) = try {
        from.inputStream().use { input -> GZIPOutputStream(to.outputStream()).use { input.copyTo(it) } }
        to.length() < from.length() * 9 / 10
    } catch (_: IOException) {
        // no room for a second copy: the plain one is kept
        false
    }

    override fun drop(drive: String, file: Entry) = drop(drive, file, except = null)

    /** Every copy of the file, older ones included. */
    private fun drop(drive: String, file: Entry, except: File?) {
        File(dir, drive).listFiles()?.filter { it.name.startsWith("${file.id}-") && it != except }?.forEach { it.delete() }
    }

    override fun clear() {
        dir.deleteRecursively()
    }

    override fun clear(drive: String) {
        File(dir, drive).deleteRecursively()
    }
}
