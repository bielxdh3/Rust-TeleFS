package io.github.bielxdh3.telefs.sheets

import io.github.bielxdh3.telefs.LeftOut
import io.github.bielxdh3.telefs.NO_EQUATION
import io.github.bielxdh3.telefs.Term
import io.github.bielxdh3.telefs.equation
import io.github.bielxdh3.telefs.graphicKind
import io.github.bielxdh3.telefs.letters
import io.github.bielxdh3.telefs.roman
import java.io.File
import java.io.IOException
import kotlin.math.sign

// What is read of a presentation; the rest is left out.
private const val MAX_SLIDES = 500
private const val MAX_BLOCKS = 500
private const val MAX_PARAGRAPHS = 2_000
private const val MAX_TEXT = 100_000
private const val MAX_CELLS = 2_000
private const val MAX_PICTURE = 20L * 1024 * 1024
// A slide's pictures are decoded together.
private const val MAX_PICTURES = 30

private const val PRESENTATION = "ppt/presentation.xml"

sealed interface Block

/** [marker] is the bullet or number of a list item, empty for plain text. */
data class Paragraph(val text: String, val level: Int = 0, val marker: String = "")

data class TextBlock(val title: Boolean, val paragraphs: List<Paragraph>) : Block

data class Table(val rows: List<List<String>>) : Block

data class Picture(val part: String, val description: String) : Block

data class Missing(val what: LeftOut) : Block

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
private class Draft(val text: String, val level: Int, val bullet: Boolean?, val number: AutoNumber?)

/** An automatic number: its [kind], such as "alphaLcParenR", and where it starts. */
private class AutoNumber(val kind: String, val start: Int) {
    fun marker(at: Int): String {
        val digits = when {
            kind.startsWith("alphaLc") -> letters(at)
            kind.startsWith("alphaUc") -> letters(at).uppercase()
            kind.startsWith("romanLc") -> roman(at)
            kind.startsWith("romanUc") -> roman(at).uppercase()
            else -> "$at"
        }
        return when {
            kind.endsWith("ParenBoth") -> "($digits)"
            kind.endsWith("ParenR") -> "$digits)"
            kind.endsWith("Plain") -> digits
            else -> "$digits."
        }
    }
}

/** What one part may still hold, so that a hostile slide cannot fill the memory. */
private class Room {
    var text = MAX_TEXT
    var paragraphs = MAX_PARAGRAPHS
    var cells = MAX_CELLS
}

/** The element the reader is at, with all it holds, as a part of an equation. */
private fun term(xml: Elements, name: String): Term {
    val value = xml.reference("val") ?: xml.attribute("val")
    if (name == "t") return Term(name, value, xml.text(), emptyList())
    val children = ArrayList<Term>()
    xml.inside { children += term(xml, it) }
    return Term(name, value, "", children)
}

private fun paragraph(xml: Elements, room: Room): Draft {
    val text = StringBuilder()
    var level = 0
    var bullet: Boolean? = null
    var number: AutoNumber? = null
    var script = 0
    xml.inside {
        when (it) {
            "r", "fld" -> script = 0
            // Thousandths of a percent above the line, below it when negative; some write "30%".
            "rPr" -> script = xml.attribute("baseline")?.removeSuffix("%")?.toDoubleOrNull()?.let { at -> sign(at).toInt() } ?: 0
            "pPr" -> level = xml.attribute("lvl")?.toIntOrNull()?.coerceIn(0, 8) ?: 0
            "buNone" -> bullet = false
            "buChar" -> bullet = true
            "buAutoNum" -> {
                bullet = true
                val start = xml.attribute("startAt")?.toIntOrNull()?.coerceIn(1, 32_767) ?: 1
                number = AutoNumber(xml.attribute("type").orEmpty(), start)
            }
            "t" -> {
                // Two characters are left for the marks, so that the room is never overrun.
                val most = room.text - text.length - if (script == 0) 0 else 2
                text.appendRun(unmarked(xml.text()).take(most.coerceAtLeast(0)), script)
            }
            "br" -> if (text.length < room.text) text.append('\n')
            "oMath", "oMathPara" -> text.append((equation(term(xml, it)) ?: NO_EQUATION).take(room.text - text.length))
            // The equation again, as a picture or as bare text.
            "Fallback" -> xml.inside { }
        }
    }
    room.text -= text.length
    return Draft(text.toString(), level, bullet, number)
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
        for (deeper in it.level + (if (it.number != null) 1 else 0) until numbers.size) numbers[deeper] = 0
        val marker = when {
            it.number != null -> it.number.marker(it.number.start + numbers[it.level]++)
            it.bullet ?: body -> "•"
            else -> ""
        }
        Paragraph(it.text, it.level, marker)
    }
}

/** A graphic frame: a table is read, anything else is marked. */
private fun frame(xml: Elements, room: Room): Block? {
    val rows = ArrayList<MutableList<String>>()
    var table = false
    var kind = ""
    xml.inside {
        when (it) {
            "graphicData" -> kind = xml.attribute("uri").orEmpty()
            "tbl" -> table = true
            // A row that got no cell is reused, so that empty ones cannot pile up.
            "tr" -> if (room.cells > 0 && rows.lastOrNull()?.isEmpty() != true) rows += ArrayList<String>()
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
    rows.removeAll { it.isEmpty() }
    return when {
        rows.isNotEmpty() -> Table(rows)
        table -> null
        else -> Missing(graphicKind(kind))
    }
}

private fun picture(xml: Elements, links: Map<String, Pair<String, String>>): Block? {
    var description = ""
    var part: String? = null
    var outside = false
    xml.inside {
        when (it) {
            "cNvPr" -> description = xml.attribute("descr").orEmpty().take(1_000)
            // A linked picture has no "embed": it is outside the file, and nothing is fetched.
            "blip" -> {
                part = links[xml.reference("embed")]?.first
                outside = xml.reference("link") != null
            }
        }
    }
    return part?.let { Picture(it, description) } ?: Missing(LeftOut.PICTURE).takeIf { outside }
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
                "graphicFrame" -> frame(xml, room)?.let(other)
                // Ink.
                "contentPart" -> other(Missing(LeftOut.OBJECT))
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
    var pictures = 0
    fun place(rank: Int, block: Block) {
        if (block is Picture && ++pictures > MAX_PICTURES) return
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
