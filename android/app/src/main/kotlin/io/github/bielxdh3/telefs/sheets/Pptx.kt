package io.github.bielxdh3.telefs.sheets

import java.io.File
import java.io.IOException

// What is read of a presentation; the rest is left out.
private const val MAX_SLIDES = 500
private const val MAX_BLOCKS = 500
private const val MAX_PARAGRAPHS = 2_000
private const val MAX_TEXT = 100_000
private const val MAX_CELLS = 2_000
private const val MAX_PICTURE = 20L * 1024 * 1024

private const val PRESENTATION = "ppt/presentation.xml"

sealed interface Block

/** [marker] is the bullet or number of a list item, empty for plain text. */
data class Paragraph(val text: String, val level: Int = 0, val marker: String = "")

data class TextBlock(val title: Boolean, val paragraphs: List<Paragraph>) : Block

data class Table(val rows: List<List<String>>) : Block

data class Picture(val part: String, val description: String) : Block

data class Slide(val blocks: List<Block>, val notes: List<String>)

/** The slides' parts, in the order the presentation shows them. */
fun openPresentation(file: File): List<String> = Parts(file).use { parts ->
    val links = parts.relationships(PRESENTATION)
    val slides = ArrayList<String>()
    parts.xml(PRESENTATION) { xml ->
        xml.each {
            if (it == "sldId" && slides.size < MAX_SLIDES) links[xml.reference("id")]?.let { link -> slides += link.first }
        }
    }
    if (slides.isEmpty()) throw IOException("no slides")
    slides
}

private class Shape(val type: String?, val placeholder: Boolean, val paragraphs: List<Draft>)

/** A paragraph as the file has it; [bullet] is null when the layout decides. */
private class Draft(val text: String, val level: Int, val bullet: Boolean?, val numbered: Boolean)

/** What one part may still hold, so that a hostile slide cannot fill the memory. */
private class Room {
    var text = MAX_TEXT
    var paragraphs = MAX_PARAGRAPHS
    var cells = MAX_CELLS
}

private fun paragraph(xml: Elements, room: Room): Draft {
    val text = StringBuilder()
    var level = 0
    var bullet: Boolean? = null
    var numbered = false
    xml.inside {
        when (it) {
            "pPr" -> level = xml.attribute("lvl")?.toIntOrNull()?.coerceIn(0, 8) ?: 0
            "buNone" -> bullet = false
            "buChar" -> bullet = true
            "buAutoNum" -> {
                bullet = true
                numbered = true
            }
            "t" -> text.append(xml.text().take(room.text - text.length))
            "br" -> if (text.length < room.text) text.append('\n')
        }
    }
    room.text -= text.length
    return Draft(text.toString(), level, bullet, numbered)
}

private fun shape(xml: Elements, room: Room): Shape {
    var type: String? = null
    var placeholder = false
    val paragraphs = ArrayList<Draft>()
    xml.inside {
        when (it) {
            "ph" -> {
                placeholder = true
                type = xml.attribute("type")
            }
            "p" -> paragraph(xml, room).let { read ->
                if (read.text.isNotBlank() && room.paragraphs > 0) {
                    room.paragraphs--
                    paragraphs += read
                }
            }
        }
    }
    return Shape(type, placeholder, paragraphs)
}

/** Body placeholders get their bullets from the layout; other text only those it names. */
private fun listed(shape: Shape): List<Paragraph> {
    val body = shape.placeholder && shape.type in setOf(null, "body", "obj")
    val numbers = IntArray(9)
    return shape.paragraphs.map {
        // A number starts again after anything at its level or above that is not numbered.
        for (deeper in it.level + (if (it.numbered) 1 else 0) until numbers.size) numbers[deeper] = 0
        val marker = when {
            it.numbered -> "${++numbers[it.level]}."
            it.bullet ?: body -> "•"
            else -> ""
        }
        Paragraph(it.text, it.level, marker)
    }
}

private fun table(xml: Elements, room: Room): Table? {
    val rows = ArrayList<MutableList<String>>()
    xml.inside {
        when (it) {
            "tr" -> if (room.cells > 0) rows += ArrayList<String>()
            "tc" -> {
                val lines = ArrayList<String>()
                xml.inside { child -> if (child == "p") lines += paragraph(xml, room).text }
                if (room.cells > 0) {
                    room.cells--
                    rows.lastOrNull()?.add(lines.joinToString("\n").trim())
                }
            }
        }
    }
    return if (rows.isEmpty()) null else Table(rows)
}

private fun picture(xml: Elements, links: Map<String, Pair<String, String>>): Picture? {
    var description = ""
    var part: String? = null
    xml.inside {
        when (it) {
            "cNvPr" -> description = xml.attribute("descr").orEmpty().take(1_000)
            // A linked picture has no "embed": it is outside the file, and nothing is fetched.
            "blip" -> part = links[xml.reference("embed")]?.first
        }
    }
    return part?.let { Picture(it, description) }
}

/** Calls [found] for each shape of a slide or of its notes, and for its tables and pictures. */
private fun shapes(
    parts: Parts,
    part: String,
    links: Map<String, Pair<String, String>>,
    onShape: (Shape) -> Unit,
    other: (Block) -> Unit = {},
) {
    val room = Room()
    parts.xml(part) { xml ->
        xml.each {
            when (it) {
                "sp" -> onShape(shape(xml, room))
                "graphicFrame" -> table(xml, room)?.let(other)
                "pic" -> picture(xml, links)?.let(other)
                // The same content again, for programs that cannot read the first choice.
                "Fallback" -> xml.inside { }
            }
        }
    }
}

// Date, footer and slide number repeat on every slide and say nothing of it.
private val FURNITURE = setOf("dt", "ftr", "sldNum", "hdr", "sldImg")

fun readSlide(file: File, part: String): Slide = Parts(file).use { parts ->
    val links = parts.relationships(part)
    // By place: title, subtitle, then the rest in the file's order.
    val placed = ArrayList<Pair<Int, Block>>()
    fun place(rank: Int, block: Block) {
        if (placed.size < MAX_BLOCKS) placed += rank to block
    }
    shapes(parts, part, links, { shape ->
        if (shape.type !in FURNITURE && shape.paragraphs.isNotEmpty()) {
            val title = shape.type == "title" || shape.type == "ctrTitle"
            val rank = if (title) 0 else if (shape.type == "subTitle") 1 else 2
            place(rank, TextBlock(title, listed(shape)))
        }
    }) { place(2, it) }
    val notes = ArrayList<String>()
    links.values.firstOrNull { it.second.endsWith("/notesSlide") }?.let { (noted) ->
        if (parts.has(noted)) {
            shapes(parts, noted, emptyMap(), { shape ->
                if (shape.type == "body") notes += shape.paragraphs.map { it.text }
            })
        }
    }
    Slide(placed.sortedBy { it.first }.map { it.second }, notes)
}

fun readPicture(file: File, part: String): ByteArray = Parts(file).use { it.bytes(part, MAX_PICTURE) }
