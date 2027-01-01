package io.github.bielxdh3.telefs.sheets

import io.github.bielxdh3.telefs.LeftOut
import io.github.bielxdh3.telefs.graphicKind
import java.io.File
import java.io.IOException
import java.util.Locale

// What is read of one sheet; the rest is cut, and the screen says so.
const val MAX_ROWS = 50_000
private const val MAX_COLUMNS = 256
private const val MAX_CELLS = 200_000
private const val MAX_MERGES = 5_000
private const val MAX_SHEETS = 256
private const val MAX_STYLES = 65_536

// How many of the things drawn over a sheet are named.
private const val MAX_MARKS = 20

/** Excel holds no more in one cell. */
private const val MAX_CELL_TEXT = 32_767

/** All the text kept of a sheet, and again of the shared strings it uses. */
private const val MAX_TEXT = 8_000_000

private const val WORKBOOK = "xl/workbook.xml"

private val ON = setOf("1", "true")

/** How a string holds a character XML cannot, or that Excel will not write as it is. */
private val ESCAPE = Regex("_x([0-9A-Fa-f]{4})_")

private fun unescaped(text: String) =
    unmarked(ESCAPE.replace(text) { it.groupValues[1].toInt(16).toChar().toString() })

class Words(val yes: String, val no: String, val locale: Locale)

data class SheetName(val name: String, val part: String)

/** [formats] is the number format of each cell style, by the style's index. */
class Workbook(val sheets: List<SheetName>, val from1904: Boolean, val formats: List<String>, val strings: String)

data class Merge(val top: Int, val left: Int, val bottom: Int, val right: Int)

class Sheet(
    private val cells: Map<Int, String>,
    val rows: Int,
    /** The longest text of each column, in characters. */
    val longest: IntArray,
    val merges: List<Merge>,
    val cut: Boolean,
    val hiddenRows: Set<Int> = emptySet(),
    val hiddenColumns: Set<Int> = emptySet(),
    /** What is drawn over the cells and not shown, with the cell it starts at, or "". */
    val leftOut: List<Pair<LeftOut, String>> = emptyList(),
) {
    val columns: Int get() = longest.size

    fun text(row: Int, column: Int): String = cells[key(row, column)].orEmpty()
}

private fun key(row: Int, column: Int) = row * MAX_COLUMNS + column

fun columnName(column: Int): String {
    var left = column
    var name = ""
    while (left >= 0) {
        name = ('A' + left % 26) + name
        left = left / 26 - 1
    }
    return name
}

/** "B12" as row 11 and column 1; null when it is not a cell's name. */
private fun cellAt(reference: String): Pair<Int, Int>? {
    var column = 0
    var at = 0
    while (at < reference.length && reference[at] in 'A'..'Z' && at < 4) column = column * 26 + (reference[at++] - 'A' + 1)
    val row = reference.substring(at).toIntOrNull() ?: return null
    return if (column == 0 || row < 1) null else row - 1 to column - 1
}

fun openWorkbook(file: File): Workbook = Parts(file).use { parts ->
    val links = parts.relationships(WORKBOOK)
    val sheets = ArrayList<SheetName>()
    var from1904 = false
    parts.xml(WORKBOOK) { xml ->
        xml.each {
            when (it) {
                "workbookPr" -> from1904 = xml.attribute("date1904") in setOf("1", "true")
                "sheet" -> {
                    val part = links[xml.reference("id")]?.first
                    val hidden = xml.attribute("state").let { state -> state != null && state != "visible" }
                    if (part != null && !hidden && sheets.size < MAX_SHEETS) {
                        sheets += SheetName(xml.attribute("name").orEmpty(), part)
                    }
                }
            }
        }
    }
    // The parts are the ones the workbook links to, whatever their names.
    fun linked(type: String, usual: String) = links.values.firstOrNull { it.second.endsWith("/$type") }?.first ?: usual
    val formats = formats(parts, linked("styles", "xl/styles.xml"))
    Workbook(sheets, from1904, formats, linked("sharedStrings", "xl/sharedStrings.xml"))
}

private fun formats(parts: Parts, styles: String): List<String> {
    if (!parts.has(styles)) return emptyList()
    val codes = HashMap<Int, String>()
    val used = ArrayList<Int>()
    parts.xml(styles) { xml ->
        xml.each {
            when (it) {
                // Only these: conditional formats have a "numFmt" of their own, with the same ids.
                "numFmts" -> xml.inside { child ->
                    val id = xml.attribute("numFmtId")?.toIntOrNull()
                    val code = xml.attribute("formatCode")
                    if (child == "numFmt" && id != null && code != null && code.length <= 255 && codes.size < MAX_STYLES) {
                        codes[id] = code
                    }
                }
                "cellXfs" -> xml.inside { child ->
                    if (child == "xf" && used.size < MAX_STYLES) used += xml.attribute("numFmtId")?.toIntOrNull() ?: 0
                }
            }
        }
    }
    return used.map { codes[it] ?: builtInFormat(it) }
}

/** The text of a string that may be split into runs; the phonetic guide is not part of it. */
private fun richText(xml: Elements): String {
    val text = StringBuilder()
    var guide = 0
    var script = 0
    xml.inside {
        if (it == "rPh") guide = xml.depth
        if (guide > 0 && xml.depth <= guide && it != "rPh") guide = 0
        if (it == "r") script = 0
        if (it == "vertAlign") script = when (xml.attribute("val")) {
            "superscript" -> 1
            "subscript" -> -1
            else -> 0
        }
        if (it == "t" && guide == 0 && text.length < MAX_CELL_TEXT) text.appendRun(unescaped(xml.text()), script)
    }
    return text.take(MAX_CELL_TEXT).toString()
}

fun readSheet(file: File, book: Workbook, index: Int, words: Words): Sheet = Parts(file).use { parts ->
    val cells = HashMap<Int, String>()
    // Cells that point into the shared strings, by cell.
    val shared = HashMap<Int, Int>()
    val merges = ArrayList<Merge>()
    val hiddenRows = HashSet<Int>()
    val hiddenColumns = HashSet<Int>()
    var drawing: String? = null
    var embedded = false
    var cut = false
    var full = false
    var characters = 0
    var row = -1
    var column = -1
    try {
        parts.xml(book.sheets[index].part, LARGE_PART) { xml ->
            xml.each { element ->
                when (element) {
                    "row" -> if (!full) {
                        row = xml.attribute("r")?.toIntOrNull()?.let { it - 1 } ?: (row + 1)
                        column = -1
                        if (row in 0 until MAX_ROWS && xml.attribute("hidden") in ON) hiddenRows += row
                    }
                    "col" -> if (xml.attribute("hidden") in ON) {
                        val from = xml.attribute("min")?.toIntOrNull()?.coerceIn(1, MAX_COLUMNS + 1)
                        val to = xml.attribute("max")?.toIntOrNull()?.coerceIn(0, MAX_COLUMNS)
                        if (from != null && to != null) for (at in from..to) hiddenColumns += at - 1
                    }
                    "drawing" -> drawing = xml.reference("id")
                    "oleObject" -> embedded = true
                    "c" -> if (!full) {
                        val at = xml.attribute("r")?.let(::cellAt)
                        row = at?.first ?: row.coerceAtLeast(0)
                        column = at?.second ?: (column + 1)
                        val type = xml.attribute("t")
                        val style = xml.attribute("s")?.toIntOrNull() ?: 0
                        var value: String? = null
                        var inline: String? = null
                        xml.inside {
                            if (it == "v") value = xml.text()
                            if (it == "is") inline = richText(xml)
                        }
                        val stored = value
                        if (stored == null && inline == null) return@each
                        if (row >= MAX_ROWS || cells.size + shared.size >= MAX_CELLS || characters >= MAX_TEXT) {
                            full = true
                            cut = true
                        } else if (column >= MAX_COLUMNS) {
                            cut = true
                        } else if (row >= 0 && column >= 0) {
                            if (type == "s") {
                                stored?.toIntOrNull()?.let { shared[key(row, column)] = it }
                            } else {
                                val text = inline ?: show(stored!!, type, style, book, words)
                                cells[key(row, column)] = text.take(MAX_CELL_TEXT).also { characters += it.length }
                            }
                        }
                    }
                    "mergeCell" -> {
                        val ends = xml.attribute("ref").orEmpty().split(':').map(::cellAt)
                        val from = ends.getOrNull(0) ?: return@each
                        val to = ends.getOrNull(1) ?: return@each
                        if (from.first >= MAX_ROWS || from.second >= MAX_COLUMNS) return@each
                        if (to.first < from.first || to.second < from.second) return@each
                        if (merges.size < MAX_MERGES) {
                            merges += Merge(
                                from.first,
                                from.second,
                                minOf(to.first, MAX_ROWS - 1),
                                minOf(to.second, MAX_COLUMNS - 1),
                            )
                        }
                    }
                }
            }
        }
    } catch (_: TooBig) {
        cut = true
    }
    if (shared.isNotEmpty()) {
        val strings = sharedStrings(parts, book.strings, shared.values.toHashSet())
        for ((cell, string) in shared) {
            val text = strings[string]
            if (text == null) cut = true else cells[cell] = text
        }
    }

    var rows = 0
    var columns = 0
    for (cell in cells.keys) {
        rows = maxOf(rows, cell / MAX_COLUMNS + 1)
        columns = maxOf(columns, cell % MAX_COLUMNS + 1)
    }
    for (merge in merges) {
        rows = maxOf(rows, merge.bottom + 1)
        columns = maxOf(columns, merge.right + 1)
    }
    val longest = IntArray(columns)
    for ((cell, text) in cells) {
        val at = cell % MAX_COLUMNS
        longest[at] = maxOf(longest[at], text.count { !isScriptMark(it) })
    }
    var leftOut = drawing?.let { drawn(parts, parts.relationships(book.sheets[index].part)[it]?.first) }.orEmpty()
    if (embedded && leftOut.isEmpty()) leftOut = listOf(LeftOut.OBJECT to "")
    hiddenRows.removeAll { it >= rows }
    hiddenColumns.removeAll { it >= columns }
    Sheet(cells, rows, longest, merges, cut, hiddenRows, hiddenColumns, leftOut)
}

/** What the drawing part of a sheet holds, each with the cell it starts at. */
private fun drawn(parts: Parts, part: String?): List<Pair<LeftOut, String>> {
    val found = ArrayList<Pair<LeftOut, String>>()
    try {
        parts.xml(part ?: throw IOException("no drawing")) { xml ->
            xml.each { if (it.endsWith("Anchor") && found.size < MAX_MARKS) anchored(xml)?.let(found::add) }
        }
    } catch (_: IOException) {
        found += LeftOut.OBJECT to ""
    }
    return found
}

private fun anchored(xml: Elements): Pair<LeftOut, String>? {
    var column = -1
    var row = -1
    var what: LeftOut? = null
    var shape = false
    xml.inside {
        when (it) {
            "from" -> xml.inside { child ->
                if (child == "col") column = xml.text().toIntOrNull() ?: -1
                if (child == "row") row = xml.text().toIntOrNull() ?: -1
            }
            "graphicData" -> what = what ?: graphicKind(xml.attribute("uri").orEmpty())
            "pic" -> what = what ?: LeftOut.PICTURE
            "sp" -> shape = true
            "t" -> what = what ?: LeftOut.TEXT_BOX
            "Fallback" -> xml.inside { }
        }
    }
    val kind = what ?: LeftOut.OBJECT.takeIf { shape } ?: return null
    // The sheet's own limits: 16,384 columns and 1,048,576 rows.
    val cell = if (column in 0..16_383 && row in 0..1_048_575) columnName(column) + (row + 1) else ""
    return kind to cell
}

private fun show(value: String, type: String?, style: Int, book: Workbook, words: Words): String = when (type) {
    "b" -> if (value == "1") words.yes else words.no
    "str" -> unescaped(value)
    "e", "d", "inlineStr" -> value
    else -> value.toDoubleOrNull()
        ?.let { formatNumber(it, book.formats.getOrElse(style) { "General" }, book.from1904, words.locale) }
        ?: value
}

/** Only the strings the sheet uses are kept. */
private fun sharedStrings(parts: Parts, part: String, wanted: Set<Int>): Map<Int, String> {
    val found = HashMap<Int, String>()
    val last = wanted.max()
    var index = -1
    var characters = 0
    try {
        parts.xml(part, LARGE_PART) { xml ->
            xml.each {
                if (it != "si") return@each
                index++
                if (index > last || characters > MAX_TEXT) return@xml
                if (index in wanted) {
                    val text = richText(xml)
                    found[index] = text
                    characters += text.length
                }
            }
        }
    } catch (_: TooBig) {
        // The sheet says that it is cut when a string is missing.
    }
    return found
}
