package io.github.bielxdh3.telefs.sheets

import io.github.bielxdh3.telefs.LeftOut
import java.io.File
import java.util.Locale
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

// Robolectric only for Android's XML parser.
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class XlsxTest {
    @get:Rule
    val folder = TemporaryFolder()

    private val file get() = File(folder.root, "book.xlsx")
    private val words = Words("TRUE", "FALSE", Locale.US)

    private fun first(file: File) = readSheet(file, openWorkbook(file), 0, words)

    @Test
    fun onlyVisibleSheetsAreListedInTheWorkbooksOrder() {
        xlsx(file, listOf("Sales" to worksheet(""), "-Secret" to worksheet(""), "Stock" to worksheet("")))
        assertEquals(listOf("Sales", "Stock"), openWorkbook(file).sheets.map { it.name })
    }

    @Test
    fun everyKindOfValueIsShown() {
        val row = """<row r="2">
            <c r="A2" t="s"><v>1</v></c>
            <c r="B2" t="inlineStr"><is><t>inline</t></is></c>
            <c r="C2"><v>1.5</v></c>
            <c r="D2" t="b"><v>1</v></c>
            <c r="E2" t="e"><v>#DIV/0!</v></c>
            <c r="F2" t="str"><f>A1&amp;"x"</f><v>stored</v></c>
            <c r="G2"><f>1+1</f><v>2</v></c>
            <c r="H2" s="1"><v>45657</v></c>
            <c r="I2" s="2"><v>0.5</v></c>
        </row>"""
        val shared = "<si><t>unused</t></si><si><r><t>two </t></r><r><t>runs</t></r><rPh><t>sound</t></rPh></si>"
        val styles = """<numFmts><numFmt numFmtId="164" formatCode="0.0%"/></numFmts>
            <cellStyleXfs><xf numFmtId="9"/></cellStyleXfs>
            <cellXfs><xf numFmtId="0"/><xf numFmtId="14"/><xf numFmtId="164"/></cellXfs>"""
        xlsx(file, listOf("S" to worksheet(row)), shared, styles)
        val sheet = first(file)
        assertEquals(
            listOf("two runs", "inline", "1.5", "TRUE", "#DIV/0!", "stored", "2", "12/31/2024", "50.0%"),
            (0..8).map { sheet.text(1, it) },
        )
        assertEquals(2, sheet.rows)
        assertEquals(9, sheet.columns)
        assertFalse(sheet.cut)
    }

    @Test
    fun aWorkbookCanCountDatesFrom1904() {
        val styles = """<cellXfs><xf numFmtId="14"/></cellXfs>"""
        xlsx(
            file,
            listOf("S" to worksheet("""<row><c s="0"><v>44195</v></c></row>""")),
            styles = styles,
            properties = """<workbookPr date1904="1"/>""",
        )
        assertEquals("12/31/2024", first(file).text(0, 0))
    }

    @Test
    fun mergedCellsAreKept() {
        val after = """<mergeCells><mergeCell ref="B2:D3"/></mergeCells>"""
        xlsx(file, listOf("S" to worksheet("""<row r="2"><c r="B2"><v>1</v></c></row>""", after)))
        val sheet = first(file)
        assertEquals(listOf(Merge(1, 1, 2, 3)), sheet.merges)
        assertEquals(3, sheet.rows)
        assertEquals(4, sheet.columns)
    }

    @Test
    fun aLongSheetIsCutAndSaysSo() {
        val rows = (1..MAX_ROWS + 5).joinToString("") { """<row r="$it"><c r="A$it"><v>$it</v></c></row>""" }
        val after = """<mergeCells><mergeCell ref="A1:B1"/></mergeCells>"""
        xlsx(file, listOf("S" to worksheet(rows, after)))
        val sheet = first(file)
        assertTrue(sheet.cut)
        assertEquals(MAX_ROWS, sheet.rows)
        assertEquals("$MAX_ROWS", sheet.text(MAX_ROWS - 1, 0))
        assertEquals(listOf(Merge(0, 0, 0, 1)), sheet.merges)
    }

    @Test
    fun aWideSheetIsCutAndSaysSo() {
        xlsx(file, listOf("S" to worksheet("""<row r="1"><c r="A1"><v>1</v></c><c r="ZZ1"><v>2</v></c></row>""")))
        val sheet = first(file)
        assertTrue(sheet.cut)
        assertEquals(1, sheet.columns)
    }

    @Test
    fun columnsAreNamedAsInASpreadsheet() {
        assertEquals(listOf("A", "Z", "AA", "IV"), listOf(0, 25, 26, 255).map(::columnName))
    }

    @Test
    fun aDocumentTypeIsRefused() {
        val hostile = """<?xml version="1.0"?><!DOCTYPE x [<!ENTITY a "aaaaaaaa">]>""" +
            worksheet("""<row><c t="str"><v>&a;</v></c></row>""")
        xlsx(file, listOf("S" to hostile))
        val book = openWorkbook(file)
        assertThrows(Exception::class.java) { readSheet(file, book, 0, words) }
    }

    @Test
    fun xmlNestedTooDeepIsRefused() {
        xlsx(file, listOf("S" to worksheet("<a>".repeat(200) + "</a>".repeat(200))))
        val book = openWorkbook(file)
        assertThrows(Exception::class.java) { readSheet(file, book, 0, words) }
    }

    @Test
    fun aPartNameOutsideTheFileIsRefused() {
        xlsx(file, listOf("S" to worksheet("")))
        assertEquals("xl/worksheets/sheet1.xml", partName("xl/workbook.xml", "worksheets/sheet1.xml"))
        assertEquals("xl/media/a.png", partName("xl/worksheets/s.xml", "../media/a.png"))
        assertEquals("ppt/a.xml", partName("xl/workbook.xml", "/ppt/a.xml"))
        assertEquals(null, partName("xl/workbook.xml", "../../outside.xml"))
    }

    @Test
    fun aFileThatIsNotAZipCannotBeOpened() {
        // How a password-protected or an old .xls file starts.
        file.writeBytes(byteArrayOf(0xD0.toByte(), 0xCF.toByte(), 0x11, 0xE0.toByte()) + ByteArray(600))
        assertThrows(Exception::class.java) { openWorkbook(file) }
    }

    // Conditional formatting carries formats of its own, with ids that may be the cells' ids.
    @Test
    fun aConditionalFormatDoesNotChangeTheCellsFormat() {
        val styles = """<numFmts><numFmt numFmtId="164" formatCode="0.00"/></numFmts>
            <cellXfs><xf numFmtId="164"/></cellXfs>
            <dxfs><dxf><numFmt numFmtId="164" formatCode="0%"/></dxf></dxfs>"""
        xlsx(file, listOf("S" to worksheet("""<row><c s="0"><v>2</v></c></row>""")), styles = styles)
        assertEquals("2.00", first(file).text(0, 0))
    }

    @Test
    fun escapedCharactersAreShownAsThemselves() {
        val row = """<row><c t="s"><v>0</v></c><c t="s"><v>1</v></c><c t="str"><v>c_x0009_d</v></c></row>"""
        xlsx(file, listOf("S" to worksheet(row)), "<si><t>a_x0009_b</t></si><si><t>_x005F_x0041_</t></si>")
        val sheet = first(file)
        assertEquals(listOf("a\tb", "_x0041_", "c\td"), (0..2).map { sheet.text(0, it) })
    }

    // The parts are found by what the workbook says of them, not by their usual names.
    @Test
    fun stringsAndStylesAreFoundUnderAnyName() {
        val type = "http://schemas.openxmlformats.org/officeDocument/2006/relationships"
        fun rel(id: String, kind: String, target: String) =
            """<Relationship Id="$id" Type="$type/$kind" Target="$target"/>"""
        zipOf(
            file,
            mapOf(
                "xl/workbook.xml" to """<workbook xmlns:r="$type"><sheets><sheet name="S" r:id="a"/></sheets></workbook>""",
                "xl/_rels/workbook.xml.rels" to "<Relationships>" + rel("a", "worksheet", "worksheets/s.xml") +
                    rel("b", "sharedStrings", "SharedStrings.xml") + rel("c", "styles", "Styles.xml") + "</Relationships>",
                "xl/worksheets/s.xml" to worksheet("""<row><c t="s"><v>0</v></c><c s="0"><v>0.5</v></c></row>"""),
                "xl/SharedStrings.xml" to "<sst><si><t>name</t></si></sst>",
                "xl/Styles.xml" to """<styleSheet><cellXfs><xf numFmtId="9"/></cellXfs></styleSheet>""",
            ),
        )
        val sheet = first(file)
        assertEquals(listOf("name", "50%"), listOf(sheet.text(0, 0), sheet.text(0, 1)))
    }

    // A document type after the root element could still define entities that grow.
    @Test
    fun aDocumentTypeInTheMiddleOfAPartDefinesNothing() {
        val hostile = worksheet("""<row><c t="str"><v>&a;</v></c></row>""")
            .replace("<sheetData>", """<!DOCTYPE x [<!ENTITY a "aaaaaaaa">]><sheetData>""")
        xlsx(file, listOf("S" to hostile))
        val book = openWorkbook(file)
        assertThrows(Exception::class.java) { readSheet(file, book, 0, words) }
    }

    // The parser holds a whole text in memory before it can be cut to a cell's length.
    @Test
    fun oneHugeStringIsNotReadWhole() {
        val row = """<row><c t="s"><v>0</v></c></row>"""
        xlsx(file, listOf("S" to worksheet(row)), "<si><t>${"x".repeat(5 * 1024 * 1024)}</t></si>")
        val sheet = first(file)
        assertTrue(sheet.cut)
        assertEquals("", sheet.text(0, 0))
    }

    @Test
    fun hiddenRowsAndColumnsAreKnown() {
        val rows = """<row r="1"><c r="A1"><v>1</v></c><c r="E1"><v>5</v></c></row>
            <row r="2" hidden="1"><c r="A2"><v>2</v></c></row><row r="3"><c r="A3"><v>3</v></c></row>
            <row r="9" hidden="1"/>"""
        val columns = """<cols><col min="2" max="3" hidden="1"/><col min="7" max="16384" hidden="true"/></cols>"""
        xlsx(file, listOf("S" to worksheet(rows).replace("<sheetData>", "$columns<sheetData>")))
        val sheet = first(file)
        // Only those among the rows and columns that are shown.
        assertEquals(setOf(1), sheet.hiddenRows)
        assertEquals(setOf(1, 2), sheet.hiddenColumns)
    }

    @Test
    fun whatIsDrawnOverTheCellsIsNamedWithItsPlace() {
        val type = "http://schemas.openxmlformats.org/officeDocument/2006/relationships"
        fun anchor(column: Int, row: Int, inside: String) =
            "<xdr:twoCellAnchor><xdr:from><xdr:col>$column</xdr:col><xdr:row>$row</xdr:row></xdr:from>" +
                "<xdr:to><xdr:col>9</xdr:col><xdr:row>9</xdr:row></xdr:to>$inside</xdr:twoCellAnchor>"
        fun frame(kind: String) =
            """<xdr:graphicFrame><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/$kind"/></a:graphic></xdr:graphicFrame>"""
        val drawing = """<xdr:wsDr xmlns:xdr="x" xmlns:a="a">""" + anchor(3, 1, frame("chart")) +
            anchor(0, 9, "<xdr:pic/>") + anchor(1, 2, frame("diagram")) +
            anchor(2, 2, "<xdr:sp><xdr:txBody><a:p><a:r><a:t>note</a:t></a:r></a:p></xdr:txBody></xdr:sp>") +
            anchor(4, 4, "<xdr:cxnSp/>") + "</xdr:wsDr>"
        zipOf(
            file,
            mapOf(
                "xl/workbook.xml" to """<workbook xmlns:r="$type"><sheets><sheet name="S" r:id="a"/></sheets></workbook>""",
                "xl/_rels/workbook.xml.rels" to relationships("a" to "worksheets/s.xml"),
                "xl/worksheets/s.xml" to """<worksheet xmlns:r="$type"><sheetData/><drawing r:id="d"/></worksheet>""",
                "xl/worksheets/_rels/s.xml.rels" to relationships("d" to "../drawings/drawing1.xml"),
                "xl/drawings/drawing1.xml" to drawing,
            ),
        )
        assertEquals(
            listOf(LeftOut.CHART to "D2", LeftOut.PICTURE to "A10", LeftOut.DIAGRAM to "B3", LeftOut.TEXT_BOX to "C3"),
            first(file).leftOut,
        )
    }

    // "m2" is not "m²": raised and lowered runs are marked apart from the rest.
    @Test
    fun raisedAndLoweredRunsAreMarkedInSharedAndInlineStrings() {
        fun run(text: String, align: String? = null) =
            "<r>" + align?.let { """<rPr><vertAlign val="$it"/></rPr>""" }.orEmpty() + "<t>$text</t></r>"
        val several = run("10") + run("6", "superscript") + run(" H") + run("2", "subscript") + run("O")
        val row = """<row><c t="s"><v>0</v></c><c t="inlineStr"><is>${run("m") + run("2", "superscript")}</is></c>
            <c t="s"><v>1</v></c><c t="str"><v>a_xFDD0_b</v></c></row>"""
        xlsx(file, listOf("S" to worksheet(row)), "<si>$several</si><si>${run("x") + run("1", "baseline")}</si>")
        val sheet = first(file)
        // A cell's own text cannot pass for a mark.
        assertEquals(
            listOf("10\uFDD06\uFDD2 H\uFDD12\uFDD2O", "m\uFDD02\uFDD2", "x1", "ab"),
            (0..3).map { sheet.text(0, it) },
        )
        // The marks take no room on screen.
        assertEquals(7, sheet.longest[0])
    }
}
