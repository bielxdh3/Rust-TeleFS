package io.github.bielxdh3.telefs.ui

import androidx.compose.ui.text.style.BaselineShift
import org.junit.Assert.assertEquals
import org.junit.Test

class ScriptedTest {
    @Test
    fun markedTextIsDrawnRaisedAndLowered() {
        val text = scripted("m\uFDD02\uFDD2 H\uFDD12\uFDD2O")
        assertEquals("m2 H2O", text.text)
        assertEquals(
            listOf(Triple(1, 2, BaselineShift.Superscript), Triple(4, 5, BaselineShift.Subscript)),
            text.spanStyles.map { Triple(it.start, it.end, it.item.baselineShift) },
        )
    }
}
