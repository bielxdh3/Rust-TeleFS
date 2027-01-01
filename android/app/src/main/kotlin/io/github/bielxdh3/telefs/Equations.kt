package io.github.bielxdh3.telefs

/** One element of an equation as Office writes it (OMML), names without prefix; [value] is its `val`. */
internal class Term(val name: String, val value: String?, val text: String, val children: List<Term>) {
    fun child(name: String) = children.firstOrNull { it.name == name }
    fun property(properties: String, name: String) = child(properties)?.child(name)
}

private const val MAX_LENGTH = 10_000

/** The equation in one line, or null when a line cannot say what it says: never a wrong one. */
internal fun equation(term: Term): String? = try {
    write(term).takeIf { it.isNotBlank() && it.length <= MAX_LENGTH }
} catch (_: Unwritable) {
    null
}

private class Unwritable : RuntimeException()

private fun refuse(): Nothing = throw Unwritable()

// Hold other elements and add nothing of their own.
private val PLAIN = setOf(
    "oMath", "e", "num", "den", "sub", "sup", "deg", "lim", "fName",
    "ins", "sdt", "sdtContent", "smartTag", "hyperlink", "customXml",
)
private val SILENT = setOf(
    "del", "moveFrom", "bookmarkStart", "bookmarkEnd", "proofErr", "commentRangeStart", "commentRangeEnd",
)

// What follows one of these could be read as part of it: "x^2" then "3" is not "x^23".
private val OPEN_ENDED = setOf("sSup", "sSub", "sSubSup", "sPre", "nary", "func", "limLow", "rad")
private val FUNCTIONS = setOf(
    "sin", "cos", "tan", "cot", "sec", "csc", "sinh", "cosh", "tanh", "log", "ln", "exp", "lim", "max", "min",
)

private fun write(term: Term): String = when (term.name) {
    "oMathPara" -> term.children.filter { it.name == "oMath" }.joinToString("; ", transform = ::write)
    in PLAIN -> line(term.children)
    "r" -> run(term)
    "sSup" -> group(part(term, "e")) + group(part(term, "sup"))
    "sSub" -> group(part(term, "e")) + "_" + group(part(term, "sub"))
    "sSubSup" -> group(part(term, "e")) + "_" + group(part(term, "sub")) + "^" + group(part(term, "sup"))
    "sPre" -> "_" + group(part(term, "sub")) + "^" + group(part(term, "sup")) + " " + group(part(term, "e"))
    "f" -> {
        // With no bar it is a binomial or a stack, not a division.
        if (term.property("fPr", "type")?.value == "noBar") refuse()
        group(part(term, "num")) + "/" + group(part(term, "den"))
    }
    "rad" -> root(term)
    "d" -> {
        fun mark(name: String, usual: String) = term.property("dPr", name)?.let { it.value.orEmpty() } ?: usual
        val inner = term.children.filter { it.name == "e" }.joinToString(mark("sepChr", "|"), transform = ::write)
        mark("begChr", "(") + inner + mark("endChr", ")")
    }
    "nary" -> {
        fun bound(name: String, hide: String, sign: String): String {
            if (on(term.property("naryPr", hide))) return ""
            val written = term.child(name)?.let(::write).orEmpty()
            return if (written.isEmpty()) "" else sign + group(written)
        }
        val sign = term.property("naryPr", "chr")?.value ?: "\u222B"
        sign + bound("sub", "subHide", "_") + bound("sup", "supHide", "^") + " " + group(part(term, "e"))
    }
    "func" -> {
        val name = part(term, "fName")
        val argument = part(term, "e")
        when {
            bracketed(argument) -> name + argument
            atom(argument) -> "$name $argument"
            else -> "$name($argument)"
        }
    }
    "limLow" -> group(part(term, "e")) + "_" + group(part(term, "lim"))
    "acc" -> marked(part(term, "e"), term.property("accPr", "chr")?.value ?: "\u0302")
    "bar" -> marked(part(term, "e"), if (term.property("barPr", "pos")?.value == "top") "\u0305" else "\u0332")
    "box" -> part(term, "e")
    "borderBox" -> {
        // A struck out term is one that cancels.
        if (term.child("borderBoxPr")?.children.orEmpty().any { it.name.startsWith("strike") }) refuse()
        part(term, "e")
    }
    "phant" -> {
        val show = term.property("phantPr", "show")
        if (show != null && !on(show)) "" else part(term, "e")
    }
    "eqArr" -> term.children.filter { it.name == "e" }.joinToString("; ", transform = ::write)
    "m" -> term.children.filter { it.name == "mr" }.joinToString("; ", "[", "]") { row ->
        row.children.filter { it.name == "e" }.joinToString(", ", transform = ::write)
    }
    else -> line(term.children)
}

private fun on(property: Term?) = property != null && property.value !in setOf("0", "false", "off")

private fun part(term: Term, name: String) = term.child(name)?.let(::write)?.takeIf { it.isNotEmpty() } ?: refuse()

private fun run(term: Term) = term.children.joinToString("") {
    when {
        it.name == "t" -> it.text
        it.name == "br" || it.name == "tab" -> " "
        it.name.endsWith("Pr") -> ""
        else -> refuse()
    }
}

private fun line(terms: List<Term>): String {
    val shown = terms.filterNot { it.name in SILENT || it.name.endsWith("Pr") }
    val out = StringBuilder()
    var open = false
    for (term in shown) {
        var piece = write(term)
        if (piece.isEmpty()) continue
        val fraction = term.name == "f" && shown.size > 1
        if (fraction) piece = "($piece)"
        val first = piece.first()
        val runsOn = open && (first.isLetterOrDigit() || first == '(' || first == '\u221A')
        val digits = term.name in OPEN_ENDED && first.isDigit() && out.lastOrNull()?.isDigit() == true
        if (runsOn || digits) out.append(' ')
        out.append(piece)
        if (out.length > MAX_LENGTH) refuse()
        open = term.name in OPEN_ENDED
    }
    return out.toString()
}

private fun root(term: Term): String {
    val hidden = on(term.property("radPr", "degHide"))
    val degree = if (hidden) "" else term.child("deg")?.let(::write).orEmpty()
    val sign = when (degree) {
        "", "2" -> "\u221A"
        "3" -> "\u221B"
        "4" -> "\u221C"
        else -> "\u221A[$degree]"
    }
    return sign + group(part(term, "e"))
}

/** A hat, a vector's arrow or a bar: only over one character can it be written. */
private fun marked(base: String, mark: String): String {
    val combines = mark.length == 1 && Character.getType(mark[0]).let {
        it == Character.NON_SPACING_MARK.toInt() || it == Character.ENCLOSING_MARK.toInt()
    }
    return if (combines && base.codePointCount(0, base.length) == 1) base + mark else refuse()
}

/** Needs no brackets to stand as a whole. */
private fun atom(text: String) = text.codePointCount(0, text.length) == 1 || text in FUNCTIONS ||
    text.all { it.isDigit() || it == '.' || it == ',' } || bracketed(text)

private fun bracketed(text: String): Boolean {
    if (text.length < 2 || text.first() !in "([{" || text.last() !in ")]}") return false
    var depth = 0
    for (at in text.indices) {
        if (text[at] in "([{") depth++
        if (text[at] in ")]}") depth--
        if (depth == 0) return at == text.lastIndex
    }
    return false
}

private fun group(text: String) = if (atom(text)) text else "($text)"
