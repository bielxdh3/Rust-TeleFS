package io.github.bielxdh3.telefs.sheets

import java.io.File
import java.util.Locale

const val MAX_ROWS = 50_000

class Words(val yes: String, val no: String, val locale: Locale)
data class SheetName(val name: String, val part: String)
class Workbook(val sheets: List<SheetName>)
data class Merge(val top: Int, val left: Int, val bottom: Int, val right: Int)
class Sheet(val rows: Int, val columns: Int, val merges: List<Merge>, val cut: Boolean) {
    fun text(row: Int, column: Int): String = TODO()
}

fun openWorkbook(file: File): Workbook = TODO()

fun readSheet(file: File, book: Workbook, index: Int, words: Words): Sheet = TODO()

fun columnName(column: Int): String = TODO()

fun partName(from: String, target: String): String? = TODO()
