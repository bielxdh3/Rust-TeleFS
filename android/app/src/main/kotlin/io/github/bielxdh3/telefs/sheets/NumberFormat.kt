package io.github.bielxdh3.telefs.sheets

import java.math.BigDecimal
import java.math.MathContext
import java.math.RoundingMode
import java.text.DecimalFormat
import java.text.DecimalFormatSymbols
import java.time.LocalDate
import java.time.LocalDateTime
import java.time.chrono.IsoChronology
import java.time.format.DateTimeFormatter
import java.time.format.DateTimeFormatterBuilder
import java.time.format.FormatStyle
import java.util.Locale
import kotlin.math.abs

// Formats 14 and 22 follow the phone's language, which no format code can say.
private const val SHORT_DATE = "\u0001date"
private const val SHORT_DATE_TIME = "\u0001datetime"

/** The code of a format that a file names by number alone. */
fun builtInFormat(id: Int): String = when (id) {
    1 -> "0"
    2 -> "0.00"
    3, 41, 42 -> "#,##0"
    4, 43, 44 -> "#,##0.00"
    5, 6, 37, 38 -> "#,##0;(#,##0)"
    7, 8, 39, 40 -> "#,##0.00;(#,##0.00)"
    9 -> "0%"
    10 -> "0.00%"
    11, 48 -> "0.00E+00"
    14 -> SHORT_DATE
    15 -> "d-mmm-yy"
    16 -> "d-mmm"
    17 -> "mmm-yy"
    18 -> "h:mm AM/PM"
    19 -> "h:mm:ss AM/PM"
    20 -> "h:mm"
    21 -> "h:mm:ss"
    22 -> SHORT_DATE_TIME
    45 -> "mm:ss"
    46 -> "[h]:mm:ss"
    47 -> "mm:ss.0"
    else -> "General"
}

/** A character of a format code; a [literal] one is shown as it is. */
private class Piece(val char: Char, val literal: Boolean, val elapsed: String? = null)

/** The parts of a code between semicolons: for positive numbers, negative ones and zero. */
private fun sections(code: String): List<List<Piece>> {
    val all = mutableListOf(mutableListOf<Piece>())
    var at = 0
    fun literal(text: String) = text.forEach { all.last() += Piece(it, true) }
    while (at < code.length) {
        val char = code[at++]
        when (char) {
            ';' -> all += mutableListOf<Piece>()
            '"' -> {
                val end = code.indexOf('"', at).let { if (it < 0) code.length else it }
                literal(code.substring(at, end))
                at = end + 1
            }
            '\\', '!' -> if (at < code.length) literal(code[at++].toString())
            '_' -> {
                literal(" ")
                at++
            }
            '*' -> at++
            '[' -> {
                val end = code.indexOf(']', at).let { if (it < 0) code.length else it }
                val inside = code.substring(at, end)
                at = end + 1
                // A currency is "[$symbol-language]"; colours and conditions are not shown.
                if (inside.startsWith("$")) {
                    literal(inside.drop(1).substringBefore('-'))
                } else if (inside.isNotEmpty() && inside.lowercase().let { it.all { c -> c == it[0] } && it[0] in "hms" }) {
                    all.last() += Piece(inside[0].lowercaseChar(), false, inside)
                }
            }
            else -> all.last() += Piece(char, false)
        }
    }
    return all
}

fun formatNumber(value: Double, code: String, from1904: Boolean, locale: Locale): String {
    if (!value.isFinite()) return value.toString()
    if (code == SHORT_DATE || code == SHORT_DATE_TIME) {
        val moment = moment(value, from1904, false) ?: return general(value, locale)
        val date = DateTimeFormatterBuilder
            .getLocalizedDateTimePattern(FormatStyle.SHORT, null, IsoChronology.INSTANCE, locale)
            .replace(Regex("y+"), "yyyy")
        val day = if (ghost(value, from1904)) date.replace(Regex("d+"), "'29'") else date
        return format(moment, if (code == SHORT_DATE) day else "$day H:mm", locale)
    }
    val sections = sections(code)
    val conditions = CONDITION.findAll(code).toList()
    if (conditions.isNotEmpty()) {
        val section = conditional(value, code, sections) ?: return general(value, locale)
        if (value >= 0) return render(value, value, section, from1904, locale)
        if (section.any(::isDate)) return general(value, locale)
        val shown = render(-value, -value, section, from1904, locale)
        // The section says the sign itself: it is for negatives alone, or writes a mark before the digits.
        val condition = CONDITION.find(code.split(';')[sections.indexOf(section)])
        val negatives = condition != null && condition.groupValues[1].startsWith("<") &&
            condition.groupValues[2].toDoubleOrNull() == 0.0
        val written = section.takeWhile { it.literal || it.char !in "0#?" }.any { it.char in "-(" }
        return if (negatives || written || shown.none { it in '1'..'9' }) shown else "-$shown"
    }
    val negative = value < 0 && sections.size >= 2
    val section = when {
        negative -> sections[1]
        value == 0.0 && sections.size >= 3 -> sections[2]
        else -> sections[0]
    }
    return render(value, if (negative) abs(value) else value, section, from1904, locale)
}

private fun isDate(piece: Piece) = !piece.literal && piece.char.lowercaseChar() in "ymdhs"

/** [value] in [section]; [size] is what digits are written: without the sign when the section has it. */
private fun render(value: Double, size: Double, section: List<Piece>, from1904: Boolean, locale: Locale): String {
    val bare = section.filter { !it.literal }.joinToString("") { it.char.toString() }.trim()
    val word = (0..section.size - 7).firstOrNull { from ->
        (0 until 7).all { !section[from + it].literal && section[from + it].char.lowercaseChar() == "general"[it] }
    }
    return when {
        // The words around "General" are a unit or brackets: kept.
        word != null -> section.take(word).text() + general(size, locale) +
            section.drop(word + 7).text()
        bare == "@" -> general(value, locale)
        section.any(::isDate) -> date(value, section, from1904, locale)
        else -> number(size, section, locale) ?: general(value, locale)
    }
}

private val CONDITION = Regex("\\[(<=|>=|<>|<|>|=)\\s*(-?[0-9.]+)\\]")

private fun List<Piece>.text() = joinToString("") { it.char.toString() }

/** The first section whose condition the number meets, else the first without one. */
private fun conditional(value: Double, code: String, sections: List<List<Piece>>): List<Piece>? {
    // A semicolon inside quotes would shift the sections: none is guessed then.
    val written = code.split(';')
    if (written.size != sections.size) return null
    val conditions = written.take(3).map { CONDITION.find(it) }
    val met = conditions.indexOfFirst { condition ->
        val limit = condition?.groupValues?.get(2)?.toDoubleOrNull() ?: return@indexOfFirst false
        when (condition.groupValues[1]) {
            "<" -> value < limit
            "<=" -> value <= limit
            ">" -> value > limit
            ">=" -> value >= limit
            "=" -> value == limit
            else -> value != limit
        }
    }
    return sections.getOrNull(if (met >= 0) met else conditions.indexOf(null))
}

/** As a cell with no format shows it: no noise of binary fractions, powers of ten when very large. */
private fun general(value: Double, locale: Locale): String {
    if (value == 0.0) return "0"
    val point = DecimalFormatSymbols.getInstance(locale).decimalSeparator
    val exact = BigDecimal.valueOf(value)
    val size = abs(value)
    if (size >= 1e11 || size < 1e-9) {
        val short = exact.round(MathContext(6, RoundingMode.HALF_UP))
        val power = short.precision() - short.scale() - 1
        val digits = short.movePointLeft(power).stripTrailingZeros().toPlainString()
        val sign = if (power < 0) "-" else "+"
        return digits.replace('.', point) + "E" + sign + abs(power).toString().padStart(2, '0')
    }
    return exact.round(MathContext(11, RoundingMode.HALF_UP)).stripTrailingZeros().toPlainString().replace('.', point)
}

/** Null when the format is of a kind the app does not draw, such as a fraction. */
private fun number(value: Double, section: List<Piece>, locale: Locale): String? {
    fun Piece.digit() = !literal && char in "0#?"
    val first = section.indexOfFirst { it.digit() }
    // Text alone, as a zero shown as a dash.
    if (first < 0) return section.text()
    val start = if (first > 0 && !section[first - 1].literal && section[first - 1].char == '.') first - 1 else first
    var end = section.indexOfLast { it.digit() } + 1
    while (end < section.size && !section[end].literal && section[end].char in ",.") end++
    val middle = section.subList(start, end)
    if (section.any { !it.literal && it.char == '/' }) return null
    // Marks between the digits of a whole number, as in a phone or a tax number.
    val marked = middle.any { it.literal || it.char in "- ()" } &&
        section.none { !it.literal && it.char in ".,%Ee" }
    if (marked) return between(value, section)
    if (middle.any { it.literal || it.char !in "0#?,.Ee+-" }) return null

    var body = middle.joinToString("") { it.char.toString() }
    val power = Regex("[Ee][+-]([0#]+)$").find(body)
    if (power != null) body = body.substring(0, power.range.first)
    var scaled = BigDecimal.valueOf(abs(value))
    while (body.endsWith(",")) {
        body = body.dropLast(1)
        scaled = scaled.movePointLeft(3)
    }
    val percents = section.count { !it.literal && it.char == '%' }
    scaled = scaled.movePointRight(2 * percents)

    var whole = body.substringBefore('.')
    // Commas just before the decimal point scale too, as in "0,,.0".
    while (whole.endsWith(",")) {
        whole = whole.dropLast(1)
        scaled = scaled.movePointLeft(3)
    }
    val decimals = body.substringAfter('.', "")
    val format = DecimalFormat("0", DecimalFormatSymbols.getInstance(locale)).apply {
        roundingMode = RoundingMode.HALF_UP
        isGroupingUsed = power == null && ',' in whole
        groupingSize = 3
        minimumIntegerDigits = if (power != null) 1 else whole.count { it == '0' }
        maximumFractionDigits = decimals.count { it in "0#?" }
        minimumFractionDigits = decimals.count { it in "0?" }
    }
    // "??" of a zero is blank, as in the accounting formats' dash; Java would write a 0.
    val blank = format.minimumIntegerDigits == 0 && format.maximumFractionDigits == 0 &&
        scaled.setScale(0, RoundingMode.HALF_UP).signum() == 0
    val digits = if (blank) {
        ""
    } else if (power == null) {
        format.format(scaled)
    } else {
        var exponent = if (scaled.signum() == 0) 0 else scaled.precision() - scaled.scale() - 1
        var mantissa = scaled.movePointLeft(exponent)
        if (mantissa.setScale(format.maximumFractionDigits, RoundingMode.HALF_UP) >= BigDecimal.TEN) {
            mantissa = mantissa.movePointLeft(1)
            exponent++
        }
        val sign = if (exponent < 0) "-" else "+"
        format.format(mantissa) + "E" + sign + abs(exponent).toString().padStart(power.groupValues[1].length, '0')
    }
    val minus = if (value < 0 && digits.any { it in '1'..'9' }) "-" else ""
    return minus + section.subList(0, start).text() + digits + section.subList(end, section.size).text()
}

/** A whole number's digits laid from the right into the places of [section]. */
private fun between(value: Double, section: List<Piece>): String {
    var left = BigDecimal.valueOf(abs(value)).setScale(0, RoundingMode.HALF_UP).toPlainString()
    val first = section.indexOfFirst { !it.literal && it.char in "0#?" }
    val out = StringBuilder()
    for (at in section.indices.reversed()) {
        val piece = section[at]
        if (piece.literal || piece.char !in "0#?") {
            out.insert(0, piece.char)
            continue
        }
        // The first place takes all the digits that are left.
        val take = if (at == first) left.length else minOf(1, left.length)
        val digit = left.takeLast(take)
        left = left.dropLast(take)
        out.insert(0, digit.ifEmpty { if (piece.char == '0') "0" else if (piece.char == '?') " " else "" })
    }
    val sign = if (value < 0 && out.any { it in '1'..'9' }) "-" else ""
    return sign + out
}

/** The moment a serial number counts to; null outside the years 1900 to 9999. */
private fun moment(value: Double, from1904: Boolean, fractions: Boolean): LocalDateTime? {
    if (value < 0 || value >= 2_958_466) return null
    val step = if (fractions) 1L else 1000L
    val millis = Math.round(value * 86_400_000 / step) * step
    val days = millis / 86_400_000
    val day = when {
        from1904 -> LocalDate.of(1904, 1, 1)
        // The 1900 calendar counts a 29 February 1900 that never was.
        days < 60 -> LocalDate.of(1899, 12, 31)
        else -> LocalDate.of(1899, 12, 30)
    }.plusDays(days)
    return day.atStartOfDay().plusNanos(millis % 86_400_000 * 1_000_000)
}

/** The 29 February 1900 of the 1900 calendar, whose moment is the 28th: only its number differs. */
private fun ghost(value: Double, from1904: Boolean) =
    !from1904 && value >= 60 && moment(value, false, false)?.toLocalDate() == LocalDate.of(1900, 2, 28)

private fun format(moment: LocalDateTime, pattern: String, locale: Locale): String =
    DateTimeFormatter.ofPattern(pattern, locale).format(moment)

private fun date(value: Double, section: List<Piece>, from1904: Boolean, locale: Locale): String {
    val text = section.joinToString("") { if (it.literal) " " else it.char.lowercaseChar().toString() }
    val fractions = "s.0" in text
    val moment = moment(value, from1904, fractions) ?: return general(value, locale)
    val halves = "am/pm" in text || "a/p" in text
    // The letters that stand for a part of the date, in order: "m" is minutes beside hours or seconds.
    val order = section.filter { !it.literal && it.char.lowercaseChar() in "ymdhs" }.map { it.char.lowercaseChar() }
    val result = StringBuilder()
    var at = 0
    var seen = 0
    while (at < section.size) {
        val piece = section[at]
        val char = piece.char.lowercaseChar()
        if (piece.literal) {
            result.append(piece.char)
            at++
        } else if (piece.elapsed != null) {
            val unit = when (char) {
                'h' -> 3600.0
                'm' -> 60.0
                else -> 1.0
            }
            val total = (Math.round(value * 86_400) / unit).toLong()
            result.append(total.toString().padStart(piece.elapsed.length, '0'))
            seen++
            at++
        } else if (char == 'a' && text.startsWith("am/pm", at)) {
            result.append(format(moment, "a", locale))
            at += 5
        } else if (char == 'a' && text.startsWith("a/p", at)) {
            result.append(if (moment.hour < 12) "A" else "P")
            at += 3
        } else if (char == '.' && text.startsWith(".0", at)) {
            var end = at + 1
            while (end < section.size && text[end] == '0') end++
            result.append(DecimalFormatSymbols.getInstance(locale).decimalSeparator)
            result.append(format(moment, "S".repeat(minOf(end - at - 1, 3)), locale))
            at = end
        } else if (char in "ymdhs") {
            var end = at + 1
            while (end < section.size && !section[end].literal && section[end].elapsed == null && text[end] == char) end++
            val length = end - at
            val minutes = char == 'm' && length <= 2 &&
                (order.getOrNull(seen - 1) == 'h' || order.getOrNull(seen + length) == 's')
            val pattern = when {
                char == 'y' -> if (length <= 2) "yy" else "yyyy"
                char == 'd' -> listOf("d", "dd", "EEE", "EEEE")[minOf(length, 4) - 1]
                char == 'h' -> (if (halves) "h" else "H").repeat(minOf(length, 2))
                char == 's' -> "s".repeat(minOf(length, 2))
                minutes -> "m".repeat(length)
                else -> "M".repeat(minOf(length, 5))
            }
            val unreal = char == 'd' && length <= 2 && ghost(value, from1904)
            result.append(if (unreal) "29" else format(moment, pattern, locale))
            seen += length
            at = end
        } else {
            result.append(piece.char)
            at++
        }
    }
    return result.toString()
}
