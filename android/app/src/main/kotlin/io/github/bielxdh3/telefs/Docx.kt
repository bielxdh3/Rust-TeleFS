package io.github.bielxdh3.telefs

import java.io.File

data class DocxSpan(
    val text: String,
    val bold: Boolean = false,
    val italic: Boolean = false,
    val underline: Boolean = false,
    val strike: Boolean = false,
    val link: String? = null,
)

data class DocxCell(val blocks: List<DocxBlock>, val span: Int)

sealed interface DocxBlock {
    data class Paragraph(val spans: List<DocxSpan>, val heading: Int, val marker: String?, val level: Int) : DocxBlock

    /** [entry] is the picture's name inside the file; null when it is not in it. */
    data class Picture(val entry: String?, val description: String) : DocxBlock

    data object PageBreak : DocxBlock

    data class Row(val table: Int, val columns: Int, val cells: List<DocxCell>) : DocxBlock
}

fun readDocx(file: File): List<DocxBlock> = emptyList()
