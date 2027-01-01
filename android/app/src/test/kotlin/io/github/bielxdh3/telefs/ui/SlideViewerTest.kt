package io.github.bielxdh3.telefs.ui

import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.activity.ComponentActivity
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import io.github.bielxdh3.telefs.AppLock
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.Tab
import io.github.bielxdh3.telefs.sheets.paragraph
import io.github.bielxdh3.telefs.sheets.pptx
import io.github.bielxdh3.telefs.sheets.shape
import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "w360dp-h640dp")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class SlideViewerTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    private val model = AppModel()
    private val handedOut = mutableListOf<File>()

    private fun open(copy: File) {
        model.qrScanned()
        model.openDrive(model.state.drives.first().id)
        var state by mutableStateOf(model.state)
        model.onChange = { state = it }
        model.onShareReady = { handedOut += it }
        rule.setContent { TeleFsTheme(false) { App(model, state, AppLock(false, { false }, { 0 }) {}) { _, _ -> {} } } }
        rule.runOnUiThread {
            model.select(Tab.Files)
            val file = model.state.entries.first { !it.isFolder }
            model.openFile(file.id)
            model.openWith()
            model.sharing(file) { copy }
        }
    }

    private fun temp(name: String) = File(rule.activity.cacheDir, "shared/one/$name").apply { parentFile!!.mkdirs() }

    private fun waitForText(text: String) =
        rule.waitUntil { rule.onAllNodesWithText(text).fetchSemanticsNodes().isNotEmpty() }

    @Test
    fun aPresentationShowsEachSlideWithItsTextTableAndNotes() {
        fun cell(text: String) = "<a:tc><a:txBody>${paragraph(text)}</a:txBody></a:tc>"
        val table = "<p:graphicFrame><a:tbl><a:tr>${cell("apples")}</a:tr></a:tbl></p:graphicFrame>"
        val copy = pptx(
            temp("deck.pptx"),
            listOf(shape(paragraph("Plan"), """type="title"""") + table),
            notes = mapOf(1 to shape(paragraph("say this"), """type="body"""")),
        )
        open(copy)
        waitForText("Plan")
        rule.onNodeWithText("Slide 1 of 1").assertExists()
        rule.onNodeWithContentDescription("Row 1, column 1: apples").assertExists()
        rule.onNodeWithText("say this").assertExists()
        assertEquals(emptyList<File>(), handedOut)
    }

    @Test
    fun anOldPowerPointFileSaysThatItCannotBeShown() {
        open(temp("old.ppt").apply { writeText("x") })
        waitForText("This file cannot be shown here.")
        assertEquals(emptyList<File>(), handedOut)
    }

    @Test
    fun aMarkStaysWhereSomethingIsLeftOut() {
        val chart = """<p:graphicFrame><a:graphic><a:graphicData uri="x/chart"/></a:graphic></p:graphicFrame>"""
        val equation = """<a:p><a14:m xmlns:a14="a14" xmlns:m="m"><m:oMath><m:box/></m:oMath></a14:m></a:p>"""
        open(pptx(temp("deck.pptx"), listOf(chart + shape(equation))))
        waitForText("[Chart not shown]")
        rule.onNodeWithText("[Equation not shown]").assertExists()
    }

    @Test
    fun raisedAndLoweredTextIsReadApartFromTheRest() {
        fun p(base: String, script: String, baseline: Int) =
            """<a:p><a:r><a:t>$base</a:t></a:r><a:r><a:rPr baseline="$baseline"/><a:t>$script</a:t></a:r></a:p>"""
        val table = "<p:graphicFrame><a:tbl><a:tr><a:tc><a:txBody>${p("m", "2", 30000)}</a:txBody></a:tc></a:tr></a:tbl></p:graphicFrame>"
        val notes = shape(p("x", "n+1", 30000), """type="body"""")
        open(pptx(temp("deck.pptx"), listOf(shape(p("H", "2", -25000)) + table), notes = mapOf(1 to notes)))
        waitForText("Slide 1 of 1")
        rule.waitUntil { rule.onAllNodesWithContentDescription("H_2").fetchSemanticsNodes().isNotEmpty() }
        rule.onNodeWithContentDescription("Row 1, column 1: m^2").assertExists()
        rule.onNodeWithContentDescription("x^(n+1)").assertExists()
    }
}
