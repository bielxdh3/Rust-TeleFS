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
