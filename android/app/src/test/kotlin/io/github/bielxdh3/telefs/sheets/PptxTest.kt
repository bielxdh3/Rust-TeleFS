package io.github.bielxdh3.telefs.sheets

import io.github.bielxdh3.telefs.LeftOut
import io.github.bielxdh3.telefs.NO_EQUATION
import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

// Robolectric only for Android's XML parser.
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class PptxTest {
    @get:Rule
    val folder = TemporaryFolder()

    private val file get() = File(folder.root, "deck.pptx")

    private fun slides() = openPresentation(file).map { readSlide(file, it) }

    private fun texts(slide: Slide) =
        slide.blocks.filterIsInstance<TextBlock>().flatMap { block -> block.paragraphs.map { it.text } }

    @Test
    fun slidesFollowThePresentationNotTheFileNames() {
        pptx(file, listOf(shape(paragraph("one")), shape(paragraph("two"))), order = listOf(2, 1))
        assertEquals(listOf(listOf("two"), listOf("one")), slides().map(::texts))
    }

    @Test
    fun theTitleComesFirstAndFooterFieldsAreLeftOut() {
        val tree = shape(paragraph("body"), """idx="1"""") +
            shape(paragraph("3"), """type="sldNum"""") +
            shape(paragraph("today"), """type="dt"""") +
            shape(paragraph("under"), """type="subTitle" idx="2"""") +
            shape(paragraph("Heading"), """type="ctrTitle"""")
        pptx(file, listOf(tree))
        val slide = slides().single()
        assertEquals(listOf("Heading", "under", "body"), texts(slide))
        assertEquals(listOf(true, false, false), slide.blocks.map { (it as TextBlock).title })
    }

    @Test
    fun listsKeepTheirMarkersAndLevels() {
        val body = paragraph("first") +
            paragraph("inner", """<a:pPr lvl="1"/>""") +
            paragraph("plain", """<a:pPr><a:buNone/></a:pPr>""") +
            paragraph("a", """<a:pPr><a:buAutoNum type="arabicPeriod"/></a:pPr>""") +
            paragraph("b", """<a:pPr><a:buAutoNum type="arabicPeriod"/></a:pPr>""")
        val free = paragraph("no bullet") + "<a:p><a:r><a:t>two</a:t></a:r><a:br/><a:r><a:t>lines</a:t></a:r></a:p><a:p/>"
        pptx(file, listOf(shape(body, """idx="1"""") + shape(free)))
        val blocks = slides().single().blocks.map { (it as TextBlock).paragraphs }
        assertEquals(
            listOf(
                Paragraph("first", 0, "•"),
                Paragraph("inner", 1, "•"),
                Paragraph("plain"),
                Paragraph("a", 0, "1."),
                Paragraph("b", 0, "2."),
            ),
            blocks[0],
        )
        assertEquals(listOf(Paragraph("no bullet"), Paragraph("two\nlines")), blocks[1])
    }

    @Test
    fun aTableIsReadByRows() {
        fun cell(text: String) = "<a:tc><a:txBody>${paragraph(text)}</a:txBody></a:tc>"
        val table = "<p:graphicFrame><a:graphic><a:graphicData><a:tbl>" +
            "<a:tr>${cell("a")}${cell("b")}</a:tr><a:tr>${cell("c")}${cell("d")}</a:tr>" +
            "</a:tbl></a:graphicData></a:graphic></p:graphicFrame>"
        pptx(file, listOf(table))
        assertEquals(Table(listOf(listOf("a", "b"), listOf("c", "d"))), slides().single().blocks.single())
    }

    @Test
    fun aPictureInsideTheFileIsKeptWithItsDescription() {
        fun picture(embed: String, description: String) =
            """<p:pic><p:nvPicPr><p:cNvPr id="2" name="x" descr="$description"/></p:nvPicPr>""" +
                """<p:blipFill><a:blip r:embed="$embed"/></p:blipFill></p:pic>"""
        pptx(file, listOf(picture("cat.png", "a cat") + picture("missing", "gone")), pictures = mapOf("cat.png" to "bytes"))
        assertEquals(Picture("ppt/media/cat.png", "a cat"), slides().single().blocks.single())
        assertEquals("bytes", readPicture(file, "ppt/media/cat.png").decodeToString())
    }

    @Test
    fun theSpeakersNotesAreReadWithoutTheSlideNumber() {
        val notes = shape(paragraph("7"), """type="sldNum"""") + shape(paragraph("say this"), """type="body" idx="1"""")
        pptx(file, listOf(shape(paragraph("x"))), notes = mapOf(1 to notes))
        assertEquals(listOf("say this"), slides().single().notes)
    }

    @Test
    fun theFallbackOfAnAlternativeIsNotShownTwice() {
        val tree = "<mc:AlternateContent xmlns:mc=\"http://schemas.openxmlformats.org/markup-compatibility/2006\">" +
            "<mc:Choice Requires=\"a14\">${shape(paragraph("once"))}</mc:Choice>" +
            "<mc:Fallback>${shape(paragraph("once"))}</mc:Fallback></mc:AlternateContent>"
        pptx(file, listOf(tree))
        assertEquals(listOf("once"), texts(slides().single()))
    }

    @Test
    fun aDamagedOrOldFileCannotBeOpened() {
        file.writeBytes(byteArrayOf(0xD0.toByte(), 0xCF.toByte(), 0x11, 0xE0.toByte()) + ByteArray(600))
        assertThrows(Exception::class.java) { openPresentation(file) }
        pptx(file, listOf("<a>".repeat(200) + "</a>".repeat(200)))
        assertThrows(Exception::class.java) { slides() }
    }

    @Test
    fun numberedListsKeepTheirKindAndStart() {
        fun item(text: String, type: String, start: String = "") =
            paragraph(text, """<a:pPr><a:buAutoNum type="$type"$start/></a:pPr>""")
        pptx(
            file,
            listOf(
                shape(item("a", "arabicPeriod", """ startAt="4"""") + item("b", "arabicPeriod", """ startAt="4"""")) +
                    shape(item("c", "alphaLcParenR") + item("d", "alphaLcParenR")) +
                    shape(item("e", "romanUcPeriod")) +
                    shape(item("f", "arabicParenBoth")),
            ),
        )
        val markers = slides().single().blocks.flatMap { block -> (block as TextBlock).paragraphs.map { it.marker } }
        assertEquals(listOf("4.", "5.", "a)", "b)", "I.", "(1)"), markers)
    }

    @Test
    fun rowsWithoutCellsAreNotKept() {
        val cell = "<a:tc><a:txBody>${paragraph("a")}</a:txBody></a:tc>"
        val rows = "<a:tr/>".repeat(10_000) + "<a:tr>$cell</a:tr>"
        pptx(file, listOf("<p:graphicFrame><a:tbl>$rows</a:tbl></p:graphicFrame>"))
        assertEquals(Table(listOf(listOf("a"))), slides().single().blocks.single())
    }

    // The pictures of a slide are decoded together: their number must have an end.
    @Test
    fun aSlideKeepsOnlySoManyPictures() {
        val picture = """<p:pic><p:blipFill><a:blip r:embed="cat.png"/></p:blipFill></p:pic>"""
        pptx(file, listOf(picture.repeat(200)), pictures = mapOf("cat.png" to "bytes"))
        assertEquals(30, slides().single().blocks.size)
    }

    @Test
    fun oneHugeTextIsNotReadWhole() {
        pptx(file, listOf(shape(paragraph("x".repeat(5 * 1024 * 1024)))))
        assertThrows(Exception::class.java) { slides() }
    }

    @Test
    fun anEquationKeepsItsPowersOrSaysThatItIsNotShown() {
        fun t(text: String) = "<m:r><m:t>$text</m:t></m:r>"
        fun math(body: String) = """<a:p><mc:AlternateContent xmlns:mc="mc" xmlns:a14="a14" xmlns:m="m">""" +
            """<mc:Choice Requires="a14"><a14:m><m:oMathPara><m:oMath>$body</m:oMath></m:oMathPara></a14:m></mc:Choice>""" +
            "<mc:Fallback><a:r><a:t>?</a:t></a:r></mc:Fallback></mc:AlternateContent></a:p>"
        val power = math("<m:sSup><m:e>${t("x")}</m:e><m:sup>${t("2")}</m:sup></m:sSup>")
        pptx(file, listOf(shape(power + math("<m:groupChr><m:e>${t("x")}</m:e></m:groupChr>"))))
        assertEquals(listOf("x^2", NO_EQUATION), texts(slides().single()))
    }

    @Test
    fun whatIsLeftOutOfASlideLeavesAMark() {
        fun frame(kind: String) = "<p:graphicFrame><a:graphic>" +
            """<a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/$kind"/></a:graphic></p:graphicFrame>"""
        val linked = """<p:pic><p:blipFill><a:blip r:link="web"/></p:blipFill></p:pic>"""
        pptx(file, listOf(frame("chart") + frame("diagram") + frame("ole") + linked + "<p:contentPart r:id=\"ink\"/>"))
        assertEquals(
            listOf(LeftOut.CHART, LeftOut.DIAGRAM, LeftOut.OBJECT, LeftOut.PICTURE, LeftOut.OBJECT).map(::Missing),
            slides().single().blocks,
        )
    }

    @Test
    fun raisedAndLoweredTextIsMarkedInShapesTablesAndNotes() {
        fun run(text: String, baseline: String? = null) =
            "<a:r>" + baseline?.let { """<a:rPr baseline="$it"/>""" }.orEmpty() + "<a:t>$text</a:t></a:r>"
        val power = "<a:p>${run("10") + run("6", "30000")}</a:p>"
        val several = "<a:p>${run("H") + run("2", "-25000") + run("O m") + run("2", "30%") + run(" z", "0") + run("!")}</a:p>"
        val table = "<p:graphicFrame><a:tbl><a:tr><a:tc><a:txBody>$power</a:txBody></a:tc></a:tr></a:tbl></p:graphicFrame>"
        val notes = shape(power, """type="body"""")
        pptx(file, listOf(shape(power + several) + table), notes = mapOf(1 to notes))
        val slide = slides().single()
        val marked = "10\uFDD06\uFDD2"
        assertEquals(listOf(marked, "H\uFDD12\uFDD2O m\uFDD02\uFDD2 z!"), texts(slide))
        assertEquals(Table(listOf(listOf(marked))), slide.blocks.last())
        assertEquals(listOf(marked), slide.notes)
    }
}
