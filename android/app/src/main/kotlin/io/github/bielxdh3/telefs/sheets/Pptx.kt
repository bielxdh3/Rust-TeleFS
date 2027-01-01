package io.github.bielxdh3.telefs.sheets

import java.io.File

sealed interface Block
data class Paragraph(val text: String, val level: Int = 0, val marker: String = "")
data class TextBlock(val title: Boolean, val paragraphs: List<Paragraph>) : Block
data class Table(val rows: List<List<String>>) : Block
data class Picture(val part: String, val description: String) : Block
data class Slide(val blocks: List<Block>, val notes: List<String>)

fun openPresentation(file: File): List<String> = TODO()

fun readSlide(file: File, part: String): Slide = TODO()

fun readPicture(file: File, part: String): ByteArray = TODO()
