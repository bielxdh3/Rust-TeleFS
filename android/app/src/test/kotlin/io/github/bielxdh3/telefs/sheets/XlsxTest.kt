package io.github.bielxdh3.telefs.sheets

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
}
