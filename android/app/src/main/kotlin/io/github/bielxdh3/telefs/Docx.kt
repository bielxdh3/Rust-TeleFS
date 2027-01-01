package io.github.bielxdh3.telefs

import android.util.Xml
import io.github.bielxdh3.telefs.sheets.Capped
import io.github.bielxdh3.telefs.sheets.MAX_STEP
import java.io.ByteArrayOutputStream
import java.io.File
import java.util.zip.ZipFile
import org.xmlpull.v1.XmlPullParser

// A document from outside is hostile until read: these bound what it can cost.
private const val MAX_XML = 16 * 1024 * 1024
private const val MAX_PICTURE = 16 * 1024 * 1024
private const val MAX_ELEMENTS = 500_000
private const val MAX_DEPTH = 100

/** A paragraph longer than this is shown in pieces: one huge text would stall the screen. */
private const val MAX_PIECE = 10_000
private const val MAX_COLUMNS = 63
private const val MAX_ROW = 100
private const val MAX_NUMBER = 32_767

data class DocxSpan(
    val text: String,
    val bold: Boolean = false,
    val italic: Boolean = false,
    val underline: Boolean = false,
    val strike: Boolean = false,
    val link: String? = null,
    /** 1 for raised text, as the 2 of m², -1 for lowered. */
    val script: Int = 0,
    /** What was here and is not shown; [text] is then empty. */
    val leftOut: LeftOut? = null,
)

data class DocxCell(val blocks: List<DocxBlock>, val span: Int)

sealed interface DocxBlock {
    data class Paragraph(val spans: List<DocxSpan>, val heading: Int, val marker: String?, val level: Int) : DocxBlock

    /** [entry] is the picture's name inside the file; null when it is not in it. */
    data class Picture(val entry: String?, val description: String) : DocxBlock

    data object PageBreak : DocxBlock

    /** The footnotes and endnotes follow. */
    data object Notes : DocxBlock

    data class Row(val table: Int, val columns: Int, val cells: List<DocxCell>) : DocxBlock
}

/** The document's final text, in order. Throws when the file cannot be shown. */
fun readDocx(file: File): List<DocxBlock> = ZipFile(file).use { zip ->
    fun rels(part: String) =
        zip.part("word/_rels/$part.xml.rels")?.children.orEmpty().associateBy { it.attrs["Id"] }
    val styles = zip.part("word/styles.xml")?.children.orEmpty().filter { it.name == "style" }
        .associateBy { it.attrs["styleId"] }
    val reader = Reader(rels("document"), styles, Numbering(zip.part("word/numbering.xml")))
    val out = mutableListOf<DocxBlock>()
    val xml = Markup(zip.bytes("word/document.xml", MAX_XML)!!)
    // One child of the body at a time, so that the whole tree is never held.
    xml.startOf("body")
    while (true) {
        when (xml.next()) {
            XmlPullParser.START_TAG -> reader.block(xml.tree(), out)
            XmlPullParser.END_TAG -> break
            XmlPullParser.END_DOCUMENT -> error("cut short")
        }
    }
    // The footnotes, then the endnotes, that the text refers to. Copied: a note may refer to notes.
    val referred = reader.notes.toList()
    if (referred.isNotEmpty()) out += DocxBlock.Notes
    for (kind in listOf("footnote", "endnote")) {
        val wanted = referred.filter { it.first.first == kind }
        if (wanted.isEmpty()) continue
        val notes = zip.part("word/${kind}s.xml")?.children.orEmpty().associateBy { it.attrs["id"] }
        reader.startNotes(rels("${kind}s"))
        for ((note, mark) in wanted) {
            val blocks = mutableListOf<DocxBlock>()
            notes[note.second]?.children?.forEach { reader.block(it, blocks) }
            val first = blocks.firstOrNull()
            if (first is DocxBlock.Paragraph && first.marker == null) {
                blocks[0] = first.copy(marker = mark)
            } else {
                val lost = if (first == null) listOf(DocxSpan("", leftOut = LeftOut.OBJECT)) else emptyList()
                blocks.add(0, DocxBlock.Paragraph(lost, 0, mark, 0))
            }
            out += blocks
        }
    }
    out
}

/** The bytes of the picture [entry] names; only ever looked up inside [file]. */
fun docxPicture(file: File, entry: String): ByteArray = ZipFile(file).use { it.bytes(entry, MAX_PICTURE)!! }

private fun ZipFile.bytes(name: String, max: Int): ByteArray? {
    val entry = getEntry(name) ?: return null
    return getInputStream(entry).use { input ->
        val out = ByteArrayOutputStream()
        val buffer = ByteArray(64 * 1024)
        while (true) {
            val read = input.read(buffer)
            if (read < 0) break
            // What is really unpacked, not the size the archive claims.
            check(out.size() + read <= max) { "too large" }
            out.write(buffer, 0, read)
        }
        out.toByteArray()
    }
}

private fun ZipFile.part(name: String): Node? = bytes(name, MAX_XML)?.let {
    val xml = Markup(it)
    xml.startOf(null)
    xml.tree()
}

/** An element; names are without their namespace prefix. */
private class Node(val name: String, val attrs: Map<String, String>) {
    val children = mutableListOf<Node>()
    val text = StringBuilder()
    val value get() = attrs["val"]
    // Asked again for every paragraph: a scan each time would stall on a huge style.
    private val named by lazy(LazyThreadSafetyMode.NONE) { children.asReversed().associateBy { it.name } }
    fun child(name: String) = named[name]

    /** A property such as bold: there, and not turned off. */
    val on get() = value !in setOf("0", "false", "off", "none")
}

/** The platform's pull parser, with no DTD and with limits on what it will walk. */
private class Markup(bytes: ByteArray) {
    private val input = Capped(bytes.inputStream(), Long.MAX_VALUE, MAX_STEP)
    private val parser = Xml.newPullParser().apply {
        setFeature(XmlPullParser.FEATURE_PROCESS_NAMESPACES, true)
        setFeature(XmlPullParser.FEATURE_PROCESS_DOCDECL, false)
        setInput(input, null)
    }
    private var elements = 0

    fun next(): Int {
        input.step()
        val event = parser.nextToken()
        check(event != XmlPullParser.DOCDECL) { "has a DTD" }
        if (event == XmlPullParser.START_TAG) {
            check(++elements <= MAX_ELEMENTS && parser.depth <= MAX_DEPTH) { "too large" }
        }
        return event
    }

    /** Moves to the start of the first element called [name], or of the first element. */
    fun startOf(name: String?) {
        while (true) {
            val event = next()
            check(event != XmlPullParser.END_DOCUMENT) { "no such element" }
            if (event == XmlPullParser.START_TAG && (name == null || parser.name == name)) return
        }
    }

    /** The element the parser is at, with all it holds. */
    fun tree(): Node {
        val attributes = (0 until parser.attributeCount)
            .associate { parser.getAttributeName(it) to parser.getAttributeValue(it) }
        val node = Node(parser.name, attributes)
        while (true) {
            when (next()) {
                XmlPullParser.START_TAG -> node.children += tree()
                XmlPullParser.END_TAG -> return node
                XmlPullParser.END_DOCUMENT -> error("cut short")
                XmlPullParser.TEXT, XmlPullParser.CDSECT, XmlPullParser.ENTITY_REF ->
                    if (node.name == "t" || node.name == "instrText") node.text.append(parser.text.orEmpty())
            }
        }
    }
}

/** Counts list items the way Word does: lists of one definition share their counters. */
private class Numbering(root: Node?) {
    private val definitions = root?.children.orEmpty().filter { it.name == "abstractNum" }.let { all ->
        // A list made from a list style has its levels in the definition that the style names.
        val styled = all.filter { it.child("styleLink") != null }.associateBy { it.child("styleLink")?.value }
        all.associateBy(
            { it.attrs["abstractNumId"] },
            { (it.child("numStyleLink")?.value?.let(styled::get) ?: it).levels("lvl") },
        )
    }
    private val overridden = mutableMapOf<String, Map<Int?, Node>>()
    private val lists = root?.children.orEmpty().filter { it.name == "num" }.associateBy { it.attrs["numId"] }
    private val counters = mutableMapOf<String?, Array<Int?>>()
    private val restarted = mutableSetOf<Pair<String, Int>>()

    private fun Node.levels(name: String) =
        children.filter { it.name == name }.associateBy { it.attrs["ilvl"]?.toIntOrNull() }

    /** The marker of the next item of list [id] at [level] (0 to 8); null when it has none. */
    fun next(id: String, level: Int): String? {
        val list = lists[id] ?: return null
        val definition = list.child("abstractNumId")?.value
        val overrides = overridden.getOrPut(id) { list.levels("lvlOverride") }
        fun lvl(at: Int) = overrides[at]?.child("lvl") ?: definitions[definition]?.get(at)
        fun start(at: Int) = (overrides[at]?.child("startOverride") ?: lvl(at)?.child("start"))
            ?.value?.toIntOrNull()?.coerceIn(0, MAX_NUMBER) ?: 1
        fun format(at: Int) = lvl(at)?.child("numFmt")?.value

        val counter = counters.getOrPut(definition) { arrayOfNulls(9) }
        if (overrides[level]?.child("startOverride") != null && restarted.add(id to level)) counter[level] = null
        counter[level] = counter[level]?.let { minOf(it + 1, MAX_NUMBER) } ?: start(level)
        for (deeper in level + 1 until counter.size) {
            if (lvl(deeper)?.child("lvlRestart")?.value != "0") counter[deeper] = null
        }

        // Word's bullets are characters of its symbol fonts, which a phone does not have.
        if (format(level) == "bullet") return "•"
        var marker = lvl(level)?.child("lvlText")?.value.orEmpty().take(50)
        // "Legal" numbering writes the levels above in digits too.
        val legal = lvl(level)?.child("isLgl")?.on == true
        for (at in 0..level) {
            val shape = format(at).takeUnless { legal && it != "decimalZero" }
            marker = marker.replace("%${at + 1}", number(counter[at] ?: start(at), shape))
        }
        return marker.ifEmpty { null }
    }

    private fun number(n: Int, format: String?) = when (format) {
        "none" -> ""
        "decimalZero" -> n.toString().padStart(2, '0')
        "lowerLetter" -> letters(n)
        "upperLetter" -> letters(n).uppercase()
        "lowerRoman" -> roman(n)
        "upperRoman" -> roman(n).uppercase()
        else -> n.toString()
    }

}

/** a … z, aa, bb … */
internal fun letters(n: Int) = if (n <= 0) "$n" else "${'a' + (n - 1) % 26}".repeat(minOf((n - 1) / 26 + 1, 8))

internal fun roman(n: Int): String {
    if (n !in 1..3999) return "$n"
    var left = n
    return buildString {
        for ((worth, sign) in ROMAN) {
            while (left >= worth) {
                append(sign)
                left -= worth
            }
        }
    }
}

private val ROMAN = listOf(
    1000 to "m", 900 to "cm", 500 to "d", 400 to "cd", 100 to "c", 90 to "xc",
    50 to "l", 40 to "xl", 10 to "x", 9 to "ix", 5 to "v", 4 to "iv", 1 to "i",
)
private val OPENABLE = Regex("^(https?|mailto):", RegexOption.IGNORE_CASE)
private val HYPERLINK = Regex("^\\s*HYPERLINK\\s+\"([^\"]*)\"")
private val HEADING = Regex("heading ([1-9])", RegexOption.IGNORE_CASE)

/** An address worth offering to open: a web page or a mail, never a file or another app's. */
private fun address(text: String?) = text?.takeIf { it.length <= 2000 && OPENABLE.containsMatchIn(it) }

/** A picture's name inside the file; null when its path would leave it. */
private fun inside(target: String): String? {
    val path = ArrayDeque<String>()
    if (!target.startsWith('/')) path.add("word")
    for (step in target.split('/')) {
        when (step) {
            "", "." -> {}
            ".." -> if (path.removeLastOrNull() == null) return null
            else -> path.add(step)
        }
    }
    return path.joinToString("/")
}

private class Field {
    val code = StringBuilder()
    var link: String? = null
    var result = false
}

private val EQUATION_FIELD = Regex("^\\s*EQ\\s", RegexOption.IGNORE_CASE)

private fun Node.term(): Term = Term(name, value, text.toString(), children.map { it.term() })

private class Reader(
    private var rels: Map<String?, Node>,
    private val styles: Map<String?, Node>,
    private val numbering: Numbering,
) {
    private var tables = 0

    // A field's start and end may be paragraphs apart.
    private val fields = ArrayDeque<Field>()

    /** The mark of each footnote and endnote referred to, by kind and id, in the text's order. */
    val notes = LinkedHashMap<Pair<String, String?>, String>()
    private val numbered = mutableMapOf<String, Int>()

    /** What follows is a notes part, with links of its own. */
    fun startNotes(links: Map<String?, Node>) {
        rels = links
        fields.clear()
    }

    private fun alone(what: LeftOut) =
        DocxBlock.Paragraph(listOf(DocxSpan("", leftOut = what)), 0, null, 0)

    fun block(node: Node, out: MutableList<DocxBlock>) {
        when (node.name) {
            "p" -> Paragraph(node, out).read()
            "tbl" -> table(node, out)
            "del", "moveFrom", "sectPr", "Fallback", "tcPr" -> {}
            "oMath", "oMathPara" -> out += equation(node.term())?.let {
                DocxBlock.Paragraph(listOf(DocxSpan(it)), 0, null, 0)
            } ?: alone(LeftOut.EQUATION)
            // Another document, or ink, put inside this one.
            "altChunk", "subDoc", "contentPart" -> out += alone(LeftOut.OBJECT)
            // Content controls, tracked insertions and the like: what they hold.
            else -> node.children.forEach { block(it, out) }
        }
    }

    // Styles build on one another; ten is more than any real chain, and ends a circular one.
    private fun style(id: String?) = generateSequence(styles[id]) { styles[it.child("basedOn")?.value] }.take(10)

    private fun found(node: Node, name: String): List<Node> = node.children.flatMap {
        when (it.name) {
            name -> listOf(it)
            "sdt", "sdtContent", "customXml", "ins", "moveTo" -> found(it, name)
            else -> emptyList()
        }
    }

    private fun table(node: Node, out: MutableList<DocxBlock>) {
        val id = tables++
        val rows = found(node, "tr").filter { it.child("trPr")?.child("del") == null }.map { row ->
            // Columns the row leaves empty at its start, so that its cells stay under their own.
            val skipped = row.child("trPr")?.child("gridBefore")?.value?.toIntOrNull() ?: 0
            val before = if (skipped > 0) listOf(DocxCell(emptyList(), minOf(skipped, MAX_COLUMNS))) else emptyList()
            before + found(row, "tc").take(MAX_COLUMNS).map { cell ->
                val blocks = mutableListOf<DocxBlock>()
                cell.children.forEach { block(it, blocks) }
                val span = cell.child("tcPr")?.child("gridSpan")?.value?.toIntOrNull() ?: 1
                DocxCell(blocks, span.coerceIn(1, MAX_COLUMNS))
            }
        }
        val grid = node.child("tblGrid")?.children?.count { it.name == "gridCol" } ?: 0
        val columns = maxOf(grid, rows.maxOfOrNull { row -> row.sumOf { it.span } } ?: 0).coerceIn(1, MAX_COLUMNS)
        for (cells in rows) {
            // A row is one item of the screen's list. One that holds a whole page layout is listed
            // as its paragraphs instead, so that it stays lazy.
            if (cells.sumOf { cell -> cell.blocks.sumOf(::weight) } > MAX_ROW) {
                cells.forEach { out += it.blocks }
            } else {
                out += DocxBlock.Row(id, columns, cells)
            }
        }
    }

    /** What a block costs to draw at once: an inner table all it holds, a picture its bitmap. */
    private fun weight(block: DocxBlock): Int = when (block) {
        is DocxBlock.Row -> block.cells.sumOf { cell -> cell.blocks.sumOf(::weight) }
        is DocxBlock.Picture -> MAX_ROW / 10
        else -> 1
    }

    private inner class Paragraph(private val node: Node, private val out: MutableList<DocxBlock>) {
        private val properties = node.child("pPr")
        private val styleId = properties?.child("pStyle")?.value
        private val spans = mutableListOf<DocxSpan>()
        private var length = 0
        private var link: String? = null
        private var format = DocxSpan("")
        private var description = ""
        private var counted = false
        private var emitted = false
        /** A note whose mark is the text that follows its reference. */
        private var ownMark: Pair<String, String?>? = null

        private val heading = run {
            val level = properties?.child("outlineLvl")?.value?.toIntOrNull()
                ?: style(styleId).firstNotNullOfOrNull { style ->
                    // Word keeps these names in English whatever its language; the ids are translated.
                    val name = style.child("name")?.value.orEmpty()
                    HEADING.matchEntire(name)?.let { it.groupValues[1].toInt() - 1 }
                        ?: 0.takeIf { name.equals("Title", ignoreCase = true) }
                        ?: style.child("pPr")?.child("outlineLvl")?.value?.toIntOrNull()
                }
            if (level != null && level in 0..8) level + 1 else 0
        }

        private fun numberingOf(name: String) =
            (sequenceOf(properties) + style(styleId).map { it.child("pPr") })
                .firstNotNullOfOrNull { it?.child("numPr")?.child(name)?.value }

        private val list = numberingOf("numId")
        private val level = if (list == null) 0 else numberingOf("ilvl")?.toIntOrNull()?.coerceIn(0, 8) ?: 0

        fun read() {
            if (properties?.child("pageBreakBefore")?.on == true) out += DocxBlock.PageBreak
            inline(node)
            // A paragraph whose end was deleted, with nothing left, is not in the final text.
            val gone = properties?.child("rPr")?.child("del") != null
            if (spans.isNotEmpty() || (!emitted && !gone)) flush()
        }

        private fun flush() {
            val marker = if (!counted && list != null) numbering.next(list, level) else null
            counted = true
            emitted = true
            out += DocxBlock.Paragraph(spans.toList(), heading, marker, level)
            spans.clear()
            length = 0
        }

        /** What comes next is not part of the line of text: close the line first. */
        private fun between(block: DocxBlock?) {
            if (spans.isNotEmpty()) flush()
            if (block != null) {
                out += block
                emitted = true
            }
        }

        private fun inline(node: Node) {
            for (child in node.children) {
                when (child.name) {
                    "r" -> run(child)
                    "hyperlink" -> {
                        val rel = rels[child.attrs["id"]]?.takeIf { it.attrs["TargetMode"] == "External" }
                        linked(child, rel?.attrs?.get("Target"))
                    }
                    "fldSimple" -> {
                        val code = child.attrs["instr"].orEmpty()
                        if (EQUATION_FIELD.containsMatchIn(code) && child.children.isEmpty()) missing(LeftOut.EQUATION)
                        linked(child, HYPERLINK.find(code)?.groupValues?.get(1))
                    }
                    "oMath", "oMathPara" -> equation(child.term())?.let(::add) ?: missing(LeftOut.EQUATION)
                    "drawing", "pict", "object" -> graphic(child)
                    "contentPart" -> missing(LeftOut.OBJECT)
                    "pPr", "del", "moveFrom", "Fallback" -> {}
                    else -> inline(child)
                }
            }
        }

        private fun linked(node: Node, target: String?) {
            val outer = link
            link = address(target) ?: outer
            inline(node)
            link = outer
        }

        private fun run(run: Node) {
            val own = run.child("rPr")
            val inherited = sequenceOf(own) +
                style(own?.child("rStyle")?.value).map { it.child("rPr") } +
                style(styleId).map { it.child("rPr") }
            fun has(name: String) = inherited.firstNotNullOfOrNull { it?.child(name) }?.on == true
            if (has("vanish")) return
            val script = when (inherited.firstNotNullOfOrNull { it?.child("vertAlign") }?.value) {
                "superscript" -> 1
                "subscript" -> -1
                else -> 0
            }
            format = DocxSpan("", has("b"), has("i"), has("u"), has("strike") || has("dstrike"), script = script)
            ownMark = null
            content(run)
        }

        private fun content(node: Node) {
            for (child in node.children) {
                when (child.name) {
                    "t" -> {
                        val text = child.text.toString()
                        ownMark?.let { if (text.isNotBlank()) notes[it] = text.trim().take(10) }
                        ownMark = null
                        add(text)
                    }
                    "footnoteReference" -> note("footnote", child)
                    "endnoteReference" -> note("endnote", child)
                    "contentPart" -> missing(LeftOut.OBJECT)
                    "tab" -> add("\t")
                    "cr" -> add("\n")
                    "noBreakHyphen" -> add("\u2011")
                    // A character of a symbol font, which a phone does not have: its place is marked.
                    "sym" -> add("\u25A1")
                    "br" -> if (child.attrs["type"] == "page") between(DocxBlock.PageBreak) else add("\n")
                    "fldChar" -> field(child.attrs["fldCharType"])
                    "instrText" -> fields.lastOrNull()?.code?.let { if (it.length < 4000) it.append(child.text.take(4000)) }
                    "drawing", "pict", "object" -> graphic(child)
                    "rPr", "del", "Fallback" -> {}
                    else -> content(child)
                }
            }
        }

        private fun field(type: String?) {
            when (type) {
                "begin" -> if (fields.size < MAX_DEPTH) fields.add(Field())
                "separate" -> fields.lastOrNull()?.let {
                    it.result = true
                    it.link = address(HYPERLINK.find(it.code)?.groupValues?.get(1))
                }
                "end" -> fields.removeLastOrNull()?.let {
                    if (!it.result && EQUATION_FIELD.containsMatchIn(it.code)) missing(LeftOut.EQUATION)
                }
            }
        }

        private fun note(kind: String, reference: Node) {
            val note = kind to reference.attrs["id"]
            if (reference.attrs["customMarkFollows"] in setOf("1", "true", "on")) {
                notes.getOrPut(note) { "*" }
                ownMark = note
                return
            }
            // Word's usual numbers: 1, 2, 3 for footnotes and i, ii, iii for endnotes.
            val mark = notes.getOrPut(note) {
                val number = (numbered[kind] ?: 0) + 1
                numbered[kind] = number
                if (kind == "endnote") roman(number) else "$number"
            }
            val outer = format
            format = format.copy(script = 1)
            add(mark)
            format = outer
        }

        private fun missing(what: LeftOut) {
            spans += DocxSpan("", leftOut = what)
            length += 20
            if (length >= MAX_PIECE) flush()
        }

        private fun graphic(node: Node) {
            description = ""
            if (!drawing(node)) missing(LeftOut.OBJECT)
        }

        /** Whether anything of [node] was shown, or marked as not shown. */
        private fun drawing(node: Node): Boolean {
            var shown = false
            for (child in node.children) {
                when (child.name) {
                    "Fallback" -> continue
                    "docPr" -> description = child.attrs["descr"].orEmpty()
                    "blip", "imagedata" -> {
                        val rel = rels[child.attrs["embed"] ?: child.attrs["link"] ?: child.attrs["id"]]
                        val target = rel?.takeIf { it.attrs["TargetMode"] != "External" }?.attrs?.get("Target")
                        between(DocxBlock.Picture(target?.let(::inside), description))
                        shown = true
                    }
                    // A text box: its paragraphs follow the line it is anchored in.
                    "txbxContent" -> {
                        between(null)
                        block(child, out)
                        shown = true
                        continue
                    }
                    "chart" -> {
                        missing(LeftOut.CHART)
                        shown = true
                    }
                    "relIds" -> {
                        missing(LeftOut.DIAGRAM)
                        shown = true
                    }
                    // WordArt keeps its words in an attribute.
                    "textpath" -> child.attrs["string"]?.let {
                        add(it)
                        shown = true
                    }
                }
                if (drawing(child)) shown = true
            }
            return shown
        }

        private fun add(text: String) {
            val style = format.copy(link = fields.lastOrNull { it.link != null }?.link ?: link)
            for (piece in text.chunked(MAX_PIECE)) {
                val last = spans.lastOrNull()
                // Word splits a phrase into many runs that look the same.
                if (last != null && last.copy(text = "") == style) {
                    spans[spans.lastIndex] = last.copy(text = last.text + piece)
                } else {
                    spans += style.copy(text = piece)
                }
                length += piece.length
                if (length >= MAX_PIECE) flush()
            }
        }
    }
}
