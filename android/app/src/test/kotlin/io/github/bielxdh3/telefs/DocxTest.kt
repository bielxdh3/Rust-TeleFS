package io.github.bielxdh3.telefs

import java.io.File
import java.util.zip.ZipEntry
import java.util.zip.ZipOutputStream
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

private const val W = "http://schemas.openxmlformats.org/wordprocessingml/2006/main"
private const val R = "http://schemas.openxmlformats.org/officeDocument/2006/relationships"

/** A DOCX built here: the parts a test needs and nothing else. */
internal fun writeDocx(
    file: File,
    body: String,
    styles: String? = null,
    numbering: String? = null,
    rels: String? = null,
    extra: Map<String, ByteArray> = emptyMap(),
): File {
    val parts = buildMap {
        put("word/document.xml", """<w:document xmlns:w="$W" xmlns:r="$R"><w:body>$body</w:body></w:document>""".toByteArray())
        styles?.let { put("word/styles.xml", """<w:styles xmlns:w="$W">$it</w:styles>""".toByteArray()) }
        numbering?.let { put("word/numbering.xml", """<w:numbering xmlns:w="$W">$it</w:numbering>""".toByteArray()) }
        rels?.let { put("word/_rels/document.xml.rels", "<Relationships>$it</Relationships>".toByteArray()) }
        putAll(extra)
    }
    return writeZip(file, parts)
}

private fun writeZip(file: File, parts: Map<String, ByteArray>): File {
    ZipOutputStream(file.outputStream()).use { zip ->
        parts.forEach { (name, bytes) ->
            zip.putNextEntry(ZipEntry(name))
            zip.write(bytes)
        }
    }
    return file
}

internal fun p(text: String, pPr: String = "") = "<w:p><w:pPr>$pPr</w:pPr><w:r><w:t>$text</w:t></w:r></w:p>"

private fun numbered(text: String, num: Int, level: Int = 0) =
    p(text, """<w:numPr><w:ilvl w:val="$level"/><w:numId w:val="$num"/></w:numPr>""")

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class DocxTest {
    @get:Rule
    val folder = TemporaryFolder()

    private fun read(
        body: String,
        styles: String? = null,
        numbering: String? = null,
        rels: String? = null,
        extra: Map<String, ByteArray> = emptyMap(),
    ) = readDocx(writeDocx(folder.newFile(), body, styles, numbering, rels, extra))

    private fun paragraphs(blocks: List<DocxBlock>) = blocks.filterIsInstance<DocxBlock.Paragraph>()

    private fun texts(blocks: List<DocxBlock>) = paragraphs(blocks).map { p -> p.spans.joinToString("") { it.text } }

    @Test
    fun boldItalicUnderlineAndStrikethroughAreKept() {
        val blocks = read(
            """<w:p><w:r><w:rPr><w:b/></w:rPr><w:t>b</w:t></w:r><w:r><w:rPr><w:i/></w:rPr><w:t>i</w:t></w:r>
            <w:r><w:rPr><w:u w:val="single"/></w:rPr><w:t>u</w:t></w:r><w:r><w:rPr><w:strike/></w:rPr><w:t>s</w:t></w:r>
            <w:r><w:rPr><w:b w:val="0"/><w:u w:val="none"/></w:rPr><w:t xml:space="preserve"> plain</w:t></w:r>
            <w:r><w:rPr><w:rStyle w:val="Strong"/></w:rPr><w:t>S</w:t></w:r></w:p>""",
            styles = """<w:style w:styleId="Strong"><w:rPr><w:b/></w:rPr></w:style>""",
        )
        assertEquals(
            listOf(
                DocxSpan("b", bold = true),
                DocxSpan("i", italic = true),
                DocxSpan("u", underline = true),
                DocxSpan("s", strike = true),
                DocxSpan(" plain"),
                DocxSpan("S", bold = true),
            ),
            paragraphs(blocks).single().spans,
        )
    }

    @Test
    fun headingsComeFromTheStyleNameOrTheOutlineLevel() {
        val blocks = read(
            p("Title", """<w:pStyle w:val="Ttulo1"/>""") + p("Sub", """<w:pStyle w:val="Mine"/>""") +
                p("Direct", """<w:outlineLvl w:val="2"/>""") + p("Body"),
            styles = """<w:style w:styleId="Ttulo1"><w:name w:val="heading 1"/></w:style>
                <w:style w:styleId="Base"><w:pPr><w:outlineLvl w:val="1"/></w:pPr></w:style>
                <w:style w:styleId="Mine"><w:basedOn w:val="Base"/></w:style>""",
        )
        assertEquals(listOf(1, 2, 3, 0), paragraphs(blocks).map { it.heading })
    }

    @Test
    fun listsAreNumberedAsWordNumbersThem() {
        val blocks = read(
            numbered("a", 1) + numbered("b", 1, 1) + numbered("c", 1, 1) + numbered("d", 1) +
                numbered("e", 1, 1) + numbered("dot", 2) + numbered("again", 3),
            numbering = """<w:abstractNum w:abstractNumId="0">
                <w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1."/></w:lvl>
                <w:lvl w:ilvl="1"><w:start w:val="1"/><w:numFmt w:val="lowerLetter"/><w:lvlText w:val="%1.%2)"/></w:lvl>
                </w:abstractNum>
                <w:abstractNum w:abstractNumId="1"><w:lvl w:ilvl="0"><w:numFmt w:val="bullet"/><w:lvlText w:val="&#xF0B7;"/></w:lvl></w:abstractNum>
                <w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num>
                <w:num w:numId="2"><w:abstractNumId w:val="1"/></w:num>
                <w:num w:numId="3"><w:abstractNumId w:val="0"/><w:lvlOverride w:ilvl="0"><w:startOverride w:val="4"/></w:lvlOverride></w:num>""",
        )
        assertEquals(listOf("1.", "1.a)", "1.b)", "2.", "2.a)", "•", "4."), paragraphs(blocks).map { it.marker })
        assertEquals(listOf(0, 1, 1, 0, 1, 0, 0), paragraphs(blocks).map { it.level })
    }

    @Test
    fun tablesKeepTheirRowsCellsAndSpans() {
        val blocks = read(
            """<w:tbl><w:tblGrid><w:gridCol/><w:gridCol/></w:tblGrid>
            <w:tr><w:tc><w:tcPr><w:gridSpan w:val="2"/></w:tcPr>${p("wide")}</w:tc></w:tr>
            <w:tr><w:tc>${p("left")}</w:tc><w:tc>${p("right")}</w:tc></w:tr></w:tbl>""",
        )
        val rows = blocks.filterIsInstance<DocxBlock.Row>()
        assertEquals(listOf(2, 2), rows.map { it.columns })
        assertEquals(listOf(listOf(2), listOf(1, 1)), rows.map { row -> row.cells.map { it.span } })
        assertEquals(listOf("left", "right"), rows[1].cells.flatMap { texts(it.blocks) })
    }

    // A row is one item of the screen's list: an enormous one would be drawn all at once.
    @Test
    fun aRowTooBigForOneItemIsListedAsItsParagraphs() {
        val many = p("x").repeat(150)
        val blocks = read("<w:tbl><w:tr><w:tc>$many</w:tc><w:tc>$many</w:tc></w:tr></w:tbl>")
        assertEquals(300, paragraphs(blocks).size)
    }

    @Test
    fun lineAndPageBreaks() {
        val blocks = read(
            """<w:p><w:r><w:t>one</w:t><w:br/><w:t>two</w:t><w:br w:type="page"/><w:t>three</w:t></w:r></w:p>""" +
                p("four", "<w:pageBreakBefore/>"),
        )
        assertEquals(listOf("one\ntwo", "three", "four"), texts(blocks))
        assertEquals(listOf(1, 3), blocks.indices.filter { blocks[it] == DocxBlock.PageBreak })
    }

    @Test
    fun onlyWebAndMailLinksAreLinks() {
        fun link(id: String) = """<w:hyperlink r:id="$id"><w:r><w:t>$id</w:t></w:r></w:hyperlink>"""
        fun rel(id: String, target: String) = """<Relationship Id="$id" Target="$target" TargetMode="External"/>"""
        val blocks = read(
            "<w:p>${link("a")}${link("b")}${link("c")}</w:p>" +
                """<w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText> HYPERLINK "https://example.org/field" </w:instrText></w:r>
                <w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>field</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r>
                <w:r><w:t>after</w:t></w:r></w:p>""",
            rels = rel("a", "https://example.org/a") + rel("b", "file:///sdcard/x") + rel("c", "mailto:x@example.org"),
        )
        assertEquals(
            listOf("https://example.org/a", null, "mailto:x@example.org", "https://example.org/field", null),
            paragraphs(blocks).flatMap { p -> p.spans.map { it.link } },
        )
    }

    @Test
    fun aPictureMustBeInsideTheFile() {
        fun drawing(id: String) =
            """<w:r><w:drawing xmlns:a="a" xmlns:wp="wp"><wp:inline><wp:docPr descr="$id"/><a:blip r:embed="$id"/></wp:inline></w:drawing></w:r>"""
        val blocks = read(
            "<w:p><w:r><w:t>see</w:t></w:r>${drawing("in")}${drawing("up")}${drawing("web")}${drawing("root")}</w:p>",
            rels = """<Relationship Id="in" Target="media/a.png"/>
                <Relationship Id="up" Target="../../outside.png"/>
                <Relationship Id="web" Target="https://example.org/a.png" TargetMode="External"/>
                <Relationship Id="root" Target="/word/media/b.png"/>""",
        )
        assertEquals(
            listOf("word/media/a.png", null, null, "word/media/b.png"),
            blocks.filterIsInstance<DocxBlock.Picture>().map { it.entry },
        )
        assertEquals("in", blocks.filterIsInstance<DocxBlock.Picture>().first().description)
    }

    @Test
    fun onlyTheFinalTextIsShown() {
        val blocks = read(
            """<w:p><w:ins><w:r><w:t>new</w:t></w:r></w:ins><w:del><w:r><w:delText>old</w:delText><w:t>old</w:t></w:r></w:del>
            <w:moveFrom><w:r><w:t>from</w:t></w:r></w:moveFrom><w:commentRangeStart w:id="0"/>
            <w:r><w:rPr><w:vanish/></w:rPr><w:t>hidden</w:t></w:r><w:r><w:commentReference w:id="0"/></w:r>
            <w:r><mc:AlternateContent xmlns:mc="mc"><mc:Choice><w:t> once</w:t></mc:Choice><mc:Fallback><w:t> twice</w:t></mc:Fallback></mc:AlternateContent></w:r></w:p>
            <w:sdt><w:sdtContent>${p("inside")}</w:sdtContent></w:sdt>""",
            extra = mapOf("word/header1.xml" to "<x/>".toByteArray(), "word/comments.xml" to "not even xml".toByteArray()),
        )
        assertEquals(listOf("new once", "inside"), texts(blocks))
    }

    private fun refused(file: File) = assertTrue("shown: ${file.name}", runCatching { readDocx(file) }.isFailure)

    private fun raw(xml: String) = writeZip(folder.newFile(), mapOf("word/document.xml" to xml.toByteArray()))

    @Test
    fun aDocumentWithADtdIsRefused() {
        refused(
            raw(
                """<?xml version="1.0"?><!DOCTYPE d [<!ENTITY a SYSTEM "file:///etc/hosts">]>
                <w:document xmlns:w="$W"><w:body>${p("&a;")}</w:body></w:document>""",
            ),
        )
    }

    @Test
    fun hostileSizesAreRefused() {
        refused(writeDocx(folder.newFile(), "<w:sdt>".repeat(200) + "</w:sdt>".repeat(200)))
        refused(writeDocx(folder.newFile(), "<w:p/>".repeat(600_000)))
        refused(writeDocx(folder.newFile(), " ".repeat(17 * 1024 * 1024)))
    }

    @Test
    fun damagedProtectedAndOldFilesAreRefused() {
        // Word's old format, and a password-protected DOCX, start like this: no ZIP.
        val old = folder.newFile().apply {
            writeBytes(byteArrayOf(0xD0.toByte(), 0xCF.toByte(), 0x11, 0xE0.toByte()) + ByteArray(2000))
        }
        refused(old)
        refused(writeZip(folder.newFile(), mapOf("other.txt" to byteArrayOf(1))))
        refused(raw("<w:document xmlns:w=\"$W\"><w:body><w:p>"))
    }

    @Test
    fun aVeryLongParagraphIsCutIntoPieces() {
        val blocks = read("<w:p>" + "<w:r><w:t>${"x".repeat(1000)}</w:t></w:r>".repeat(25) + "</w:p>")
        assertEquals(25_000, texts(blocks).sumOf { it.length })
        assertTrue(texts(blocks).size > 1)
    }

    private fun level(at: Int, format: String, text: String, more: String = "") =
        """<w:lvl w:ilvl="$at"><w:start w:val="1"/><w:numFmt w:val="$format"/><w:lvlText w:val="$text"/>$more</w:lvl>"""

    private fun list(levels: String) =
        """<w:abstractNum w:abstractNumId="0">$levels</w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num>"""

    @Test
    fun legalNumberingShowsEveryLevelInDigits() {
        val blocks = read(
            numbered("a", 1) + numbered("b", 1, 1),
            numbering = list(level(0, "upperRoman", "%1.") + level(1, "decimal", "%1.%2", "<w:isLgl/>")),
        )
        assertEquals(listOf("I.", "1.1"), paragraphs(blocks).map { it.marker })
    }

    @Test
    fun aLevelThatNeverRestartsGoesOnCounting() {
        val blocks = read(
            numbered("a", 1) + numbered("b", 1, 1) + numbered("c", 1) + numbered("d", 1, 1),
            numbering = list(level(0, "decimal", "%1.") + level(1, "decimal", "%2)", """<w:lvlRestart w:val="0"/>""")),
        )
        assertEquals(listOf("1.", "1)", "2.", "2)"), paragraphs(blocks).map { it.marker })
    }

    // Word writes a list made from a list style like this: the levels are in the style's definition.
    @Test
    fun aListOfAListStyleKeepsItsNumbers() {
        val blocks = read(
            numbered("a", 1) + numbered("b", 1),
            numbering = """<w:abstractNum w:abstractNumId="0"><w:numStyleLink w:val="Mine"/></w:abstractNum>
                <w:abstractNum w:abstractNumId="1"><w:styleLink w:val="Mine"/>${level(0, "decimal", "%1.")}</w:abstractNum>
                <w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num>
                <w:num w:numId="2"><w:abstractNumId w:val="1"/></w:num>""",
        )
        assertEquals(listOf("1.", "2."), paragraphs(blocks).map { it.marker })
    }

    @Test
    fun aRowThatStartsLaterKeepsItsCellsUnderTheRightColumns() {
        val blocks = read(
            """<w:tbl><w:tblGrid><w:gridCol/><w:gridCol/></w:tblGrid>
            <w:tr><w:trPr><w:gridBefore w:val="1"/></w:trPr><w:tc>${p("second")}</w:tc></w:tr></w:tbl>""",
        )
        val row = blocks.single() as DocxBlock.Row
        assertEquals(listOf("", "second"), row.cells.map { texts(it.blocks).joinToString("") })
    }

    // "m2" is not "m²": the raised text must stay apart from the rest.
    @Test
    fun raisedAndLoweredTextIsNotMergedWithTheRest() {
        val blocks = read(
            """<w:p><w:r><w:t>10</w:t></w:r><w:r><w:rPr><w:vertAlign w:val="superscript"/></w:rPr><w:t>6</w:t></w:r></w:p>""",
        )
        assertEquals(listOf("10", "6"), paragraphs(blocks).single().spans.map { it.text })
    }

    @Test
    fun aSymbolThatCannotBeDrawnLeavesAMark() {
        val blocks = read(
            """<w:p><w:r><w:t xml:space="preserve">x </w:t><w:sym w:font="Symbol" w:char="F0B3"/><w:t xml:space="preserve"> 5</w:t></w:r></w:p>""",
        )
        assertEquals(listOf("x \u25A1 5"), texts(blocks))
    }

    @Test
    fun aRowHoldingALongInnerTableIsListedInPieces() {
        val inner = "<w:tbl>" + ("<w:tr><w:tc>" + p("x").repeat(3) + "</w:tc></w:tr>").repeat(50) + "</w:tbl>"
        assertEquals(50, read("<w:tbl><w:tr><w:tc>$inner</w:tc></w:tr></w:tbl>").size)
    }

    // Each picture is a decoded bitmap: many in one item of the list would all be held at once.
    @Test
    fun aRowOfManyPicturesIsListedOneByOne() {
        val picture = """<w:r><w:drawing xmlns:a="a"><a:blip r:embed="x"/></w:drawing></w:r>"""
        val blocks = read("<w:tbl><w:tr><w:tc><w:p>${picture.repeat(30)}</w:p></w:tc></w:tr></w:tbl>")
        assertEquals(30, blocks.filterIsInstance<DocxBlock.Picture>().size)
    }

    // A style or a list with a huge number of children must not be searched again for every paragraph.
    @Test
    fun aHugeStyleDoesNotStallTheReader() {
        val file = writeDocx(
            folder.newFile(),
            p("x", """<w:pStyle w:val="S"/>""").repeat(10_000),
            styles = """<w:style w:styleId="S">${"<w:x/>".repeat(200_000)}</w:style>""",
        )
        val from = System.nanoTime()
        assertEquals(10_000, readDocx(file).size)
        assertTrue("too slow", System.nanoTime() - from < 20_000_000_000)
    }
}
