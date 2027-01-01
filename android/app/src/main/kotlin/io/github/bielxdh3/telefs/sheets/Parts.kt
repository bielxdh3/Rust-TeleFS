package io.github.bielxdh3.telefs.sheets

import android.util.Xml
import java.io.Closeable
import java.io.File
import java.io.FilterInputStream
import java.io.IOException
import java.io.InputStream
import java.util.zip.ZipFile
import org.xmlpull.v1.XmlPullParser

// An Office file is a ZIP of XML, and comes from anyone: every size, depth and count is capped.
private const val MAX_DEPTH = 64
private const val MAX_ELEMENTS = 4_000_000
internal const val SMALL_PART = 8L * 1024 * 1024
internal const val LARGE_PART = 64L * 1024 * 1024

/** The parser holds a whole text, comment or attribute in memory: the most it takes in at one step. */
internal const val MAX_STEP = 4L * 1024 * 1024

/** A part has more bytes or elements than the app reads. */
class TooBig : IOException()

/** The file [target] names, seen from the part [from]; null when it would leave the ZIP. */
fun partName(from: String, target: String): String? {
    val path = if (target.startsWith("/")) target else from.substringBeforeLast('/', "") + "/" + target
    val names = ArrayList<String>()
    for (name in path.split('/')) {
        when (name) {
            "", "." -> {}
            ".." -> if (names.isEmpty()) return null else names.removeAt(names.lastIndex)
            else -> names += name
        }
    }
    return names.joinToString("/")
}

internal class Capped(
    input: InputStream,
    private var left: Long,
    private val atOnce: Long = Long.MAX_VALUE,
) : FilterInputStream(input) {
    private var taken = 0L

    /** The parser is about to be asked for its next piece. */
    fun step() {
        taken = 0
    }

    override fun read(): Int = super.read().also { if (it >= 0) count(1) }

    override fun read(buffer: ByteArray, offset: Int, length: Int): Int =
        super.read(buffer, offset, length).also { if (it > 0) count(it) }

    private fun count(bytes: Int) {
        left -= bytes
        taken += bytes
        if (left < 0 || taken > atOnce) throw TooBig()
    }
}

/** One XML part, read forwards. */
internal class Elements(private val parser: XmlPullParser, private val input: Capped) {
    private var count = 0

    val name: String get() = parser.name
    val depth: Int get() = parser.depth

    fun next(): Int {
        input.step()
        val event = parser.next()
        if (event == XmlPullParser.START_TAG) {
            if (parser.depth > MAX_DEPTH) throw IOException("nested too deep")
            if (++count > MAX_ELEMENTS) throw TooBig()
        }
        return event
    }

    /** Calls [visit] at the start of each element until the part ends. */
    inline fun each(visit: (String) -> Unit) {
        while (true) {
            when (next()) {
                XmlPullParser.START_TAG -> visit(name)
                XmlPullParser.END_DOCUMENT -> return
            }
        }
    }

    /** Calls [visit] at the start of each element inside the current one, and consumes its end. */
    inline fun inside(visit: (String) -> Unit) {
        val outer = depth
        while (true) {
            when (next()) {
                XmlPullParser.START_TAG -> visit(name)
                XmlPullParser.END_TAG -> if (depth <= outer) return
                XmlPullParser.END_DOCUMENT -> throw IOException("the part ends too soon")
            }
        }
    }

    fun attribute(name: String): String? = parser.getAttributeValue(null, name)

    /** An attribute of another namespace, as `r:id` is. */
    fun reference(name: String): String? = (0 until parser.attributeCount)
        .firstOrNull { parser.getAttributeName(it) == name && parser.getAttributeNamespace(it).isNotEmpty() }
        ?.let(parser::getAttributeValue)

    /** The text of an element that has no elements of its own. */
    fun text(): String {
        input.step()
        return parser.nextText()
    }
}

internal class Parts(file: File) : Closeable {
    private val zip = ZipFile(file)

    fun has(name: String) = zip.getEntry(name) != null

    fun <T> xml(name: String, most: Long = SMALL_PART, read: (Elements) -> T): T {
        val entry = zip.getEntry(name) ?: throw IOException("missing part")
        return Capped(zip.getInputStream(entry), most, MAX_STEP).use { input ->
            val parser = Xml.newPullParser()
            // Android turns it on: a document type further down would still define entities.
            parser.setFeature(XmlPullParser.FEATURE_PROCESS_DOCDECL, false)
            parser.setInput(input, null)
            // A document type can define entities that grow without end: Office files have none.
            while (true) {
                input.step()
                val event = parser.nextToken()
                if (event == XmlPullParser.DOCDECL) throw IOException("document type")
                if (event == XmlPullParser.START_TAG || event == XmlPullParser.END_DOCUMENT) break
            }
            read(Elements(parser, input))
        }
    }

    /** A part that is not XML, such as a picture. */
    fun bytes(name: String, most: Long): ByteArray {
        val entry = zip.getEntry(name) ?: throw IOException("missing part")
        return Capped(zip.getInputStream(entry), most).use { it.readBytes() }
    }

    /** What [part] links to inside the file, by id. Links to the outside are left out. */
    fun relationships(part: String): Map<String, Pair<String, String>> {
        val rels = part.substringBeforeLast('/', "") + "/_rels/" + part.substringAfterLast('/') + ".rels"
        val found = HashMap<String, Pair<String, String>>()
        if (!has(rels)) return found
        xml(rels) { xml ->
            xml.each {
                if (it != "Relationship" || xml.attribute("TargetMode") == "External") return@each
                val id = xml.attribute("Id") ?: return@each
                val target = xml.attribute("Target")?.let { target -> partName(part, target) } ?: return@each
                found[id] = target to xml.attribute("Type").orEmpty()
            }
        }
        return found
    }

    override fun close() = zip.close()
}
