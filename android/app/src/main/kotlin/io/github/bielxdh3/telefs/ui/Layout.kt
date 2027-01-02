package io.github.bielxdh3.telefs.ui

// Both use the screen's size, not the space left, so that opening the keyboard does not move a
// focused field to another place in the layout.

/** Too little width for this text size: actions go under their text instead of beside it. */
fun narrowScreen(widthDp: Int, fontScale: Float) = widthDp / fontScale < 250

/** Too little height for fixed headers and footers around a list. */
fun shortScreen(heightDp: Int, fontScale: Float) = heightDp / fontScale < 480

/** Whether this box of the code is the one being typed into. */
fun activeBox(box: Int, typed: Int, focused: Boolean) = focused && box == typed
