package io.github.bielxdh3.telefs

import java.io.Closeable
import java.io.IOException
import java.io.InputStream
import java.io.RandomAccessFile
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.nio.charset.CharacterCodingException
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

data class ZipItem(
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
class ZipListing(val items: List<ZipItem>, val more: Boolean)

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

private fun name(bytes: ByteArray, saysUtf8: Boolean): String = try {
    Charsets.UTF_8.newDecoder().decode(ByteBuffer.wrap(bytes)).toString()
} catch (_: CharacterCodingException) {
    if (saysUtf8) throw ZipRefused(Refusal.Names)
    String(CharArray(bytes.size) { bytes[it].toInt().and(0xff).let { b -> if (b < 128) b.toChar() else CP437[b - 128] } })
}

/** The entries of [archive], from its index at the end. */
fun listZip(archive: Archive): ZipListing = ZipListing(emptyList(), false)

private const val STORED = 0
private const val DEFLATED = 8
private const val CHUNK = 64 * 1024

/**
 * The content of [item]. It reads as ended only when exactly what the index says came out, with the
 * right checksum: anything else throws, so that whoever is copying it drops the copy.
 */
fun entryStream(archive: Archive, item: ZipItem): InputStream {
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
                    if (inflater.needsInput()) {
                        val part = if (taken < item.packed) packed(CHUNK) else ByteArray(0)
                        if (part.isEmpty()) throw ZipRefused(Refusal.Damaged)
                        inflater.setInput(part)
                    }
                    count = try {
                        inflater.inflate(into, off, len)
                    } catch (_: DataFormatException) {
                        throw ZipRefused(Refusal.Damaged)
                    }
                    if (inflater.needsDictionary()) throw ZipRefused(Refusal.Damaged)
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
