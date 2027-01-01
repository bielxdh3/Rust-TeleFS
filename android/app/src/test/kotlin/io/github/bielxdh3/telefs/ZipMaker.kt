package io.github.bielxdh3.telefs

import java.io.ByteArrayOutputStream
import java.io.File
import java.io.InputStream
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.zip.CRC32
import java.util.zip.Deflater
import java.util.zip.DeflaterOutputStream

/** An entry written as told, true or not. */
class Raw(
    val name: ByteArray,
    val data: ByteArray = ByteArray(0),
    val deflate: Boolean = false,
    val flags: Int = 0,
    val size: Long? = null,
    val crc: Long? = null,
    /** More of the index's extra field. */
    val extra: ByteArray = ByteArray(0),
) {
    constructor(name: String, text: String = name, deflate: Boolean = false, flags: Int = 0) :
        this(name.toByteArray(), text.toByteArray(), deflate, flags)
}

private fun le(size: Int, fill: ByteBuffer.() -> Unit) =
    ByteBuffer.allocate(size).order(ByteOrder.LITTLE_ENDIAN).apply(fill).array()

private fun deflated(data: ByteArray): ByteArray {
    val out = ByteArrayOutputStream()
    val deflater = Deflater(6, true)
    DeflaterOutputStream(out, deflater).use { it.write(data) }
    deflater.end()
    return out.toByteArray()
}

/** With [wide], sizes and places are only in the ZIP64 records. */
fun rawZip(entries: List<Raw>, wide: Boolean = false): ByteArray {
    val out = ByteArrayOutputStream()
    val index = ByteArrayOutputStream()
    for (entry in entries) {
        val offset = out.size().toLong()
        val packed = if (entry.deflate) deflated(entry.data) else entry.data
        val crc = entry.crc ?: CRC32().apply { update(entry.data) }.value
        val size = entry.size ?: entry.data.size.toLong()
        val method = if (entry.deflate) 8 else 0
        out.write(
            le(30) {
                putInt(0x04034b50).putShort(20).putShort(entry.flags.toShort()).putShort(method.toShort())
                putInt(0).putInt(crc.toInt()).putInt(packed.size).putInt(size.toInt())
                putShort(entry.name.size.toShort()).putShort(0)
            },
        )
        out.write(entry.name)
        out.write(packed)
        index.write(
            le(46) {
                putInt(0x02014b50).putShort(45).putShort(45).putShort(entry.flags.toShort()).putShort(method.toShort())
                putInt(0).putInt(crc.toInt())
                putInt(if (wide) -1 else packed.size).putInt(if (wide) -1 else size.toInt())
                putShort(entry.name.size.toShort()).putShort(((if (wide) 28 else 0) + entry.extra.size).toShort()).putShort(0)
                putShort(0).putShort(0).putInt(0).putInt(if (wide) -1 else offset.toInt())
            },
        )
        index.write(entry.name)
        if (wide) index.write(le(28) { putShort(1).putShort(24).putLong(size).putLong(packed.size.toLong()).putLong(offset) })
        index.write(entry.extra)
    }
    val start = out.size().toLong()
    out.write(index.toByteArray())
    if (wide) {
        val record = out.size().toLong()
        out.write(
            le(56) {
                putInt(0x06064b50).putLong(44).putShort(45).putShort(45).putInt(0).putInt(0)
                putLong(entries.size.toLong()).putLong(entries.size.toLong()).putLong(index.size().toLong()).putLong(start)
            },
        )
        out.write(le(20) { putInt(0x07064b50).putInt(0).putLong(record).putInt(1) })
    }
    out.write(
        le(22) {
            val count = (if (wide) 0xffff else entries.size).toShort()
            putInt(0x06054b50).putShort(0).putShort(0).putShort(count).putShort(count)
            putInt(if (wide) -1 else index.size()).putInt(if (wide) -1 else start.toInt()).putShort(0)
        },
    )
    return out.toByteArray()
}

fun zipFile(vararg entries: Raw, wide: Boolean = false): File =
    File.createTempFile("archive", ".zip").apply {
        deleteOnExit()
        writeBytes(rawZip(entries.toList(), wide))
    }

/** A drive in memory. As the real one, it keeps nothing of a file whose copy failed. */
class TreeDrive : Repository {
    override val drives = listOf(Drive(1, "TeleFS"))
    private val all = mutableListOf<Entry>()
    override val entries get() = all.toList()
    val contents = mutableMapOf<Int, String>()
    var adding: (String) -> Unit = {}
    var zip: File? = null
    private var next = 1

    fun put(name: String, parent: Int?, folder: Boolean, size: Long = 0): Entry =
        Entry(next++, name, parent, folder, size, java.time.LocalDate.of(2026, 12, 31), false).also { all += it }

    override fun createFolder(parent: Int?, name: String) {
        check(entries.none { it.parent == parent && it.name.equals(name, ignoreCase = true) }) { "exists: $name" }
        put(name, parent, true)
    }

    override fun archive(id: Int): Archive = FileArchive(zip!!)

    override fun destination() = Destination { parent, name, source: InputStream ->
        check(entries.none { it.parent == parent && it.name.equals(name, ignoreCase = true) }) { "exists: $name" }
        adding(name)
        val bytes = source.readBytes()
        contents[put(name, parent, false, bytes.size.toLong()).id] = bytes.decodeToString()
    }

    private fun path(entry: Entry): String =
        entry.parent?.let { up -> path(entries.first { it.id == up }) + "/" }.orEmpty() + entry.name

    /** Every file by its path, with its text. */
    fun files() = entries.filter { !it.isFolder && it.id in contents }.associate { path(it) to contents[it.id] }

    fun folders() = entries.filter { it.isFolder }.map(::path)
}
