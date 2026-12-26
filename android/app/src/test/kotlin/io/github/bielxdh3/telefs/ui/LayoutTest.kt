package io.github.bielxdh3.telefs.ui

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class LayoutTest {
    @Test
    fun rowsStackTheirActionsOnlyWhenTheTextWouldBeSqueezed() {
        assertTrue(narrowScreen(320, 2f))
        assertTrue(narrowScreen(360, 1.5f))
        assertFalse(narrowScreen(320, 1f))
        assertFalse(narrowScreen(411, 1.3f))
    }

    @Test
    fun headersScrollAwayInLandscapeAndWithLargeText() {
        assertTrue(shortScreen(360, 1f))
        assertTrue(shortScreen(640, 2f))
        assertFalse(shortScreen(640, 1f))
        assertFalse(shortScreen(800, 1.5f))
    }

    @Test
    fun aCodeBoxIsMarkedOnlyWhileTheFieldHasFocus() {
        assertTrue(activeBox(box = 2, typed = 2, focused = true))
        assertFalse(activeBox(box = 2, typed = 2, focused = false))
        assertFalse(activeBox(box = 1, typed = 2, focused = true))
    }
}
