package io.github.bielxdh3.telefs.ui

import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.style.BaselineShift
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.em
import io.github.bielxdh3.telefs.sheets.stretches

/** Raised and lowered text drawn as the Word screen draws it. */
internal fun scripted(marked: String): AnnotatedString = buildAnnotatedString {
    for ((text, script) in stretches(marked)) {
        if (script == 0) {
            append(text)
        } else {
            val shift = if (script > 0) BaselineShift.Superscript else BaselineShift.Subscript
            withStyle(SpanStyle(baselineShift = shift, fontSize = 0.75.em)) { append(text) }
        }
    }
}
