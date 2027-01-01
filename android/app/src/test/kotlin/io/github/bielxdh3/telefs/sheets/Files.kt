package io.github.bielxdh3.telefs.sheets

import java.io.File
import java.util.zip.ZipEntry
import java.util.zip.ZipOutputStream

/** A ZIP of XML parts, written into [file]: the test files are made here, none is committed. */
fun zipOf(file: File, parts: Map<String, String>): File {
    file.parentFile!!.mkdirs()
    ZipOutputStream(file.outputStream()).use { zip ->
        for ((name, text) in parts) {
            zip.putNextEntry(ZipEntry(name))
            zip.write(text.toByteArray())
            zip.closeEntry()
        }
    }
    return file
}

private const val R = "http://schemas.openxmlformats.org/officeDocument/2006/relationships"
private const val MAIN = "http://schemas.openxmlformats.org/spreadsheetml/2006/main"

fun relationships(vararg targets: Pair<String, String>) =
    """<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">""" +
        targets.joinToString("") { (id, target) -> """<Relationship Id="$id" Target="$target"/>""" } +
        "</Relationships>"

fun worksheet(rows: String, after: String = "") =
    """<worksheet xmlns="$MAIN"><sheetData>$rows</sheetData>$after</worksheet>"""

/** A workbook with these sheets (name to XML); a name starting with "-" is hidden. */
fun xlsx(
    file: File,
    sheets: List<Pair<String, String>>,
    shared: String = "",
    styles: String = "",
    properties: String = "",
): File {
    val list = sheets.mapIndexed { i, (name, _) ->
        val hidden = if (name.startsWith("-")) """ state="hidden"""" else ""
        """<sheet name="${name.removePrefix("-")}" sheetId="${i + 1}" r:id="rId${i + 1}"$hidden/>"""
    }.joinToString("")
    val parts = mutableMapOf(
        "_rels/.rels" to relationships("rId1" to "xl/workbook.xml"),
        "xl/workbook.xml" to
            """<workbook xmlns="$MAIN" xmlns:r="$R">$properties<sheets>$list</sheets></workbook>""",
        "xl/_rels/workbook.xml.rels" to
            relationships(*sheets.indices.map { "rId${it + 1}" to "worksheets/sheet${it + 1}.xml" }.toTypedArray()),
        "xl/sharedStrings.xml" to """<sst xmlns="$MAIN">$shared</sst>""",
        "xl/styles.xml" to """<styleSheet xmlns="$MAIN">$styles</styleSheet>""",
    )
    sheets.forEachIndexed { i, (_, xml) -> parts["xl/worksheets/sheet${i + 1}.xml"] = xml }
    return zipOf(file, parts)
}

private const val SLIDE_NS =
    """xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="$R""""

/** A shape holding these paragraphs; [placeholder] is what the layout calls it. */
fun shape(paragraphs: String, placeholder: String? = null): String {
    val ph = placeholder?.let { "<p:nvSpPr><p:nvPr><p:ph $it/></p:nvPr></p:nvSpPr>" }.orEmpty()
    return "<p:sp>$ph<p:txBody>$paragraphs</p:txBody></p:sp>"
}

fun paragraph(text: String, properties: String = "") = "<a:p>$properties<a:r><a:t>$text</a:t></a:r></a:p>"

private fun slideXml(root: String, tree: String) =
    "<p:$root $SLIDE_NS><p:cSld><p:spTree>$tree</p:spTree></p:cSld></p:$root>"

/**
 * A presentation of these slides (each the content of its shape tree). [order] lists them by file
 * number as the presentation shows them; [notes] and [pictures] go by file number and by name.
 */
fun pptx(
    file: File,
    slides: List<String>,
    order: List<Int> = slides.indices.map { it + 1 },
    notes: Map<Int, String> = emptyMap(),
    pictures: Map<String, String> = emptyMap(),
): File {
    val ids = order.joinToString("") { """<p:sldId id="${255 + it}" r:id="rId$it"/>""" }
    val parts = mutableMapOf(
        "ppt/presentation.xml" to "<p:presentation $SLIDE_NS><p:sldIdLst>$ids</p:sldIdLst></p:presentation>",
        "ppt/_rels/presentation.xml.rels" to
            relationships(*slides.indices.map { "rId${it + 1}" to "slides/slide${it + 1}.xml" }.toTypedArray()),
    )
    slides.forEachIndexed { i, tree ->
        val number = i + 1
        parts["ppt/slides/slide$number.xml"] = slideXml("sld", tree)
        val links = pictures.keys.map { it to "../media/$it" }.toMutableList()
        notes[number]?.let {
            parts["ppt/notesSlides/notesSlide$number.xml"] = slideXml("notes", it)
            links += "rIdNotes" to "../notesSlides/notesSlide$number.xml"
        }
        parts["ppt/slides/_rels/slide$number.xml.rels"] = relationships(*links.toTypedArray())
            .replace("""Id="rIdNotes"""", """Id="rIdNotes" Type="$R/notesSlide"""")
    }
    for ((name, bytes) in pictures) parts["ppt/media/$name"] = bytes
    return zipOf(file, parts)
}
