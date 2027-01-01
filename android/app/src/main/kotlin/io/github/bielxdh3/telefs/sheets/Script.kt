package io.github.bielxdh3.telefs.sheets

// Raised and lowered runs stay marked inside the text, so that every place that keeps a string keeps them.
// Noncharacters: no real text holds them, and the readers drop them from what a file says.
private const val RAISED = '\uFDD0'
private const val LOWERED = '\uFDD1'
private const val PLAIN = '\uFDD2'

internal fun isScriptMark(char: Char) = char in RAISED..PLAIN

internal fun unmarked(text: String) = text.filterNot(::isScriptMark)

/** [script] is 1 for raised text, as the 2 of m², -1 for lowered, 0 for neither. */
internal fun StringBuilder.appendRun(text: String, script: Int) {
    if (script == 0 || text.isBlank()) append(text) else append(if (script > 0) RAISED else LOWERED).append(text).append(PLAIN)
}

/** The text in stretches, each with its script; neighbouring runs alike are one. */
internal fun stretches(marked: String): List<Pair<String, Int>> {
    val found = ArrayList<Pair<String, Int>>()
    val text = StringBuilder()
    var script = 0
    var next = 0
    for (char in marked) {
        if (isScriptMark(char)) {
            next = if (char == RAISED) 1 else if (char == LOWERED) -1 else 0
        } else {
            if (next != script && text.isNotEmpty()) {
                found += text.toString() to script
                text.clear()
            }
            script = next
            text.append(char)
        }
    }
    if (text.isNotEmpty()) found += text.toString() to script
    return found
}

/** The text on one line with no raising, as equations are written: "10^6", "H_2 O". */
internal fun written(marked: String): String {
    val out = StringBuilder()
    var previous = 0
    for ((text, script) in stretches(marked)) {
        if (script == 0) {
            // What follows must not be read as part of the power.
            if (previous != 0 && (text.first().isLetterOrDigit() || text.first() == '(')) out.append(' ')
            out.append(text)
        } else {
            val alone = text.codePointCount(0, text.length) == 1 || text.all { it.isDigit() || it == '.' || it == ',' }
            out.append(if (script > 0) '^' else '_').append(if (alone) text else "($text)")
        }
        previous = script
    }
    return out.toString()
}
