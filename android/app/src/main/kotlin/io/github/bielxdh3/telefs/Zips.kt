package io.github.bielxdh3.telefs

import java.io.Closeable
import java.io.IOException
import java.io.InputStream
import java.io.RandomAccessFile
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.nio.charset.CharacterCodingException
import java.util.Locale
import java.util.zip.CRC32
import java.util.zip.DataFormatException
import java.util.zip.Inflater

/*
 * A ZIP read by ranges, so that one on a drive is never copied whole to the phone. The archive is
 * somebody else's: nothing it says about itself is believed without being checked.
 */

/** The bytes of an archive. */
interface Archive : Closeable {
    val size: Long

    /** Up to [length] bytes from [offset]; empty only at the end. */
    fun read(offset: Long, length: Int): ByteArray

    /** Gives up on a read in progress. */
    fun cancel() = Unit
}

class FileArchive(file: java.io.File) : Archive {
    private val data = RandomAccessFile(file, "r")
    override val size = data.length()

    override fun read(offset: Long, length: Int): ByteArray {
        data.seek(offset)
        val out = ByteArray(minOf(length.toLong(), size - offset).coerceAtLeast(0).toInt())
        data.readFully(out)
        return out
    }

    override fun close() = data.close()
}

enum class Refusal { Damaged, Password, TooMany, TooBig, NoSpace, Names, Failed }

class ZipRefused(val reason: Refusal) : IOException(reason.name)

data class ArchivedItem(
    /** As the archive has it: not safe to use as a path. */
    val name: String,
    val size: Long,
    val packed: Long,
    /** Where its header starts. */
    val offset: Long,
    val method: Int,
    val crc: Long,
    val encrypted: Boolean,
) {
    val directory get() = name.endsWith('/') || name.endsWith('\\')
}

/** [more]: the archive has more entries than are listed. */
class ZipListing(val items: List<ArchivedItem>, val more: Boolean)

/** The most entries read from an archive. */
const val MAX_ZIP_ENTRIES = 10_000

/** The most of the index that is read: what bounds the memory a hostile archive can take. */
private const val MAX_INDEX = 16 * 1024 * 1024

private const val END = 0x06054b50
private const val END64 = 0x06064b50
private const val LOCATOR64 = 0x07064b50
private const val ENTRY = 0x02014b50
private const val LOCAL = 0x04034b50
private const val NARROW = 0xffffffffL

/** What the old DOS code page has above ASCII: names written without saying they are UTF-8. */
private const val CP437 =
    "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒáíóúñÑªº¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀" +
        "αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u00a0"

/** The same for a Windows in Western Europe or Brazil, which has ã and õ where 437 has line drawing. */
private const val CP850 =
    "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜø£Ø×ƒáíóúñÑªº¿®¬½¼¡«»░▒▓│┤ÁÂÀ©╣║╗╝¢¥┐" +
        "└┴┬├─┼ãÃ╚╔╩╦╠═╬¤ðÐÊËÈıÍÎÏ┘┌█▄¦Ì▀ÓßÔÒõÕµþÞÚÛÙýÝ¯´\u00ad±‗¾¶§÷¸°¨·¹³²■\u00a0"

private fun Archive.exactly(offset: Long, length: Int): ByteBuffer {
    if (offset < 0 || offset + length > size) throw ZipRefused(Refusal.Damaged)
    val out = ByteArray(length)
    var done = 0
    while (done < length) {
        val part = read(offset + done, length - done)
        if (part.isEmpty()) throw ZipRefused(Refusal.Damaged)
        part.copyInto(out, done)
        done += part.size
    }
    return ByteBuffer.wrap(out).order(ByteOrder.LITTLE_ENDIAN)
}

private fun ByteBuffer.u16(at: Int) = getShort(at).toInt() and 0xffff

private fun ByteBuffer.u32(at: Int) = getInt(at).toLong() and NARROW

/**
 * The name in UTF-8 that Info-ZIP's extra field keeps beside [raw], if it was made for [raw]: a
 * program that renames without knowing the field leaves the old one behind.
 */
private fun aside(index: ByteBuffer, at: Int, bytes: Int, raw: ByteArray): String? {
    if (bytes < 5 || index.get(at).toInt() != 1 || index.u32(at + 1) != CRC32().apply { update(raw) }.value) return null
    val text = ByteArray(bytes - 5).also { index.duplicate().apply { position(at + 5) }.get(it) }
    return name(text, true)
}

private fun name(bytes: ByteArray, saysUtf8: Boolean): String = try {
    Charsets.UTF_8.newDecoder().decode(ByteBuffer.wrap(bytes)).toString()
} catch (_: CharacterCodingException) {
    if (saysUtf8) throw ZipRefused(Refusal.Names)
    // Nothing says which code page: the phone's language is the best guess at the computer's.
    val page = if (Locale.getDefault().language == "pt") CP850 else CP437
    String(CharArray(bytes.size) { bytes[it].toInt().and(0xff).let { b -> if (b < 128) b.toChar() else page[b - 128] } })
}

/** The entries of [archive], from its index at the end. */
fun listZip(archive: Archive): ZipListing {
    val size = archive.size
    val tail = minOf(size, 22L + 0xffff).toInt()
    if (tail < 22) throw ZipRefused(Refusal.Damaged)
    val last = archive.exactly(size - tail, tail)
    val at = (tail - 22 downTo 0).firstOrNull { last.getInt(it) == END && it + 22 + last.u16(it + 20) <= tail }
        ?: throw ZipRefused(Refusal.Damaged)
    var end = size - tail + at
    var length = last.u32(at + 12)
    var start = last.u32(at + 16)
    if (last.u16(at + 10) == 0xffff || length == NARROW || start == NARROW) {
        val locator = archive.exactly(end - 20, 20)
        if (locator.getInt(0) != LOCATOR64) throw ZipRefused(Refusal.Damaged)
        // Something put before the archive moves everything: the record is then just before the locator.
        var record = locator.getLong(8)
        if (record < 0 || record > end - 76 || archive.exactly(record, 4).getInt(0) != END64) record = end - 76
        val wide = archive.exactly(record, 56)
        if (wide.getInt(0) != END64) throw ZipRefused(Refusal.Damaged)
        length = wide.getLong(40)
        start = wide.getLong(48)
        end = record
    }
    if (length > MAX_INDEX) throw ZipRefused(Refusal.TooMany)
    val shift = end - length - start
    if (length < 0 || start < 0 || shift < 0) throw ZipRefused(Refusal.Damaged)
    val index = archive.exactly(end - length, length.toInt())
    val items = mutableListOf<ArchivedItem>()
    var next = 0
    while (next < index.limit()) {
        if (items.size == MAX_ZIP_ENTRIES) return ZipListing(items, true)
        if (next + 46 > index.limit() || index.getInt(next) != ENTRY) throw ZipRefused(Refusal.Damaged)
        val flags = index.u16(next + 8)
        val named = index.u16(next + 28)
        val extra = index.u16(next + 30)
        val past = next + 46 + named + extra + index.u16(next + 32)
        if (past > index.limit()) throw ZipRefused(Refusal.Damaged)
        var packed = index.u32(next + 20)
        var real = index.u32(next + 24)
        var offset = index.u32(next + 42)
        val raw = ByteArray(named).also { index.duplicate().apply { position(next + 46) }.get(it) }
        var unicode: String? = null
        // ZIP64: what does not fit in 32 bits is in an extra field, in this order.
        var field = next + 46 + named
        while (field + 4 <= next + 46 + named + extra) {
            val bytes = index.u16(field + 2)
            if (index.u16(field) == 0x7075 && field + 4 + bytes <= next + 46 + named + extra) {
                unicode = aside(index, field + 4, bytes, raw)
            }
            if (index.u16(field) == 1) {
                var value = field + 4
                fun wide(): Long {
                    if (value + 8 > field + 4 + bytes || value + 8 > past) throw ZipRefused(Refusal.Damaged)
                    return index.getLong(value).also { value += 8 }
                }
                if (real == NARROW) real = wide()
                if (packed == NARROW) packed = wide()
                if (offset == NARROW) offset = wide()
            }
            field += 4 + bytes
        }
        if (real < 0 || packed < 0 || offset < 0) throw ZipRefused(Refusal.Damaged)
        items += ArchivedItem(
            unicode ?: name(raw, flags and 0x800 != 0), real, packed, offset + shift,
            index.u16(next + 10), index.u32(next + 16), flags and 1 != 0,
        )
        next = past
    }
    return ZipListing(items, false)
}

private const val STORED = 0
private const val DEFLATED = 8
private const val CHUNK = 64 * 1024

/**
 * The content of [item]. It reads as ended only when exactly what the index says came out, with the
 * right checksum: anything else throws, so that whoever is copying it drops the copy.
 */
fun entryStream(archive: Archive, item: ArchivedItem): InputStream {
    if (item.encrypted) throw ZipRefused(Refusal.Password)
    if (item.method != STORED && item.method != DEFLATED) throw ZipRefused(Refusal.Damaged)
    val header = archive.exactly(item.offset, 30)
    if (header.getInt(0) != LOCAL) throw ZipRefused(Refusal.Damaged)
    val first = item.offset + 30 + header.u16(26) + header.u16(28)
    if (item.packed > archive.size - first) throw ZipRefused(Refusal.Damaged)
    return object : InputStream() {
        private val inflater = if (item.method == DEFLATED) Inflater(true) else null
        private val sum = CRC32()
        private var taken = 0L
        private var given = 0L

        private fun packed(most: Int): ByteArray {
            val part = archive.read(first + taken, minOf(most.toLong(), item.packed - taken).toInt())
            taken += part.size
            return part
        }

        override fun read(): Int {
            val one = ByteArray(1)
            return if (read(one, 0, 1) < 0) -1 else one[0].toInt() and 0xff
        }

        override fun read(into: ByteArray, off: Int, len: Int): Int {
            if (len == 0) return 0
            var count = 0
            if (inflater == null) {
                val part = if (taken < item.packed) packed(len) else ByteArray(0)
                part.copyInto(into, off)
                count = part.size
            } else {
                while (count == 0 && !inflater.finished()) {
                    count = try {
                        inflater.inflate(into, off, len)
                    } catch (_: DataFormatException) {
                        throw ZipRefused(Refusal.Damaged)
                    }
                    if (inflater.needsDictionary()) throw ZipRefused(Refusal.Damaged)
                    // Only after an inflate that gave nothing: zlib can have taken all its input and still hold output.
                    if (count == 0 && !inflater.finished() && inflater.needsInput()) {
                        val part = if (taken < item.packed) packed(CHUNK) else ByteArray(0)
                        if (part.isEmpty()) throw ZipRefused(Refusal.Damaged)
                        inflater.setInput(part)
                    }
                }
            }
            if (count > 0) {
                given += count
                // Counted as it comes out: the size in the index is only what it claims.
                if (given > item.size) throw ZipRefused(Refusal.Damaged)
                sum.update(into, off, count)
                return count
            }
            if (given != item.size || sum.value != item.crc) throw ZipRefused(Refusal.Damaged)
            return -1
        }

        override fun close() {
            inflater?.end()
        }
    }
}
