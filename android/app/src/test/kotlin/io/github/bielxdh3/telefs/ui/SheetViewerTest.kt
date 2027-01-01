package io.github.bielxdh3.telefs.ui

import androidx.activity.ComponentActivity
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.test.assertWidthIsAtLeast
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import io.github.bielxdh3.telefs.AppLock
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.Tab
import io.github.bielxdh3.telefs.sheets.worksheet
import io.github.bielxdh3.telefs.sheets.xlsx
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
class SheetViewerTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    private val model = AppModel()
    private val handedOut = mutableListOf<File>()

    private fun open(copy: File, show: (@Composable () -> Unit) -> Unit = { rule.setContent(it) }) {
        model.qrScanned()
        model.openDrive(model.state.drives.first().id)
        var state by mutableStateOf(model.state)
        model.onChange = { state = it }
        model.onShareReady = { handedOut += it }
        show { TeleFsTheme(false) { App(model, state, AppLock(false, { false }, { 0 }) {}) { _, _ -> {} } } }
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

    private fun waitForCell(description: String) =
        rule.waitUntil { rule.onAllNodesWithContentDescription(description).fetchSemanticsNodes().isNotEmpty() }

    @Test
    fun aWorkbookShowsATabPerSheetAndCellsWithTheirRowAndColumn() {
        val copy = xlsx(
            temp("book.xlsx"),
            listOf(
                "Sales" to worksheet("""<row r="2"><c r="B2" t="inlineStr"><is><t>apples</t></is></c></row>"""),
                "Stock" to worksheet("""<row r="1"><c r="A1"><v>7</v></c></row>"""),
            ),
        )
        open(copy)
        waitForCell("Row 2, column B: apples")
        rule.onNodeWithContentDescription("Row 1, column A: empty").assertExists()
        rule.onNodeWithText("Stock").performClick()
        waitForCell("Row 1, column A: 7")
        assertEquals(emptyList<File>(), handedOut)
    }

    @Test
    fun theChosenSheetStaysAfterThePhoneIsTurned() {
        val restoration = StateRestorationTester(rule)
        val copy = xlsx(
            temp("book.xlsx"),
            listOf("Sales" to worksheet(""), "Stock" to worksheet("""<row r="1"><c r="A1"><v>7</v></c></row>""")),
        )
        open(copy, restoration::setContent)
        waitForText("Stock")
        rule.onNodeWithText("Stock").performClick()
        waitForCell("Row 1, column A: 7")
        restoration.emulateSavedInstanceStateRestore()
        waitForCell("Row 1, column A: 7")
    }

    // Large text must not turn a number into a cut one.
    @Test
    fun columnsGrowWithTheTextSize() {
        val copy = xlsx(temp("book.xlsx"), listOf("S" to worksheet("""<row r="1"><c r="A1"><v>12345678901</v></c></row>""")))
        open(copy) { content ->
            rule.setContent {
                CompositionLocalProvider(LocalDensity provides Density(LocalDensity.current.density, 2f)) { content() }
            }
        }
        waitForCell("Row 1, column A: 12345678901")
        rule.onNodeWithContentDescription("Row 1, column A: 12345678901").assertWidthIsAtLeast(180.dp)
    }

    @Test
    fun anOldExcelFileSaysThatItCannotBeShown() {
        open(temp("old.xls").apply { writeText("x") })
        waitForText("This file cannot be shown here.")
        assertEquals(emptyList<File>(), handedOut)
    }

    @Test
    fun aWorkbookWithADefaultAppIsHandedToIt() {
        model.hasDefaultApp = { true }
        val copy = xlsx(temp("book.xlsx"), listOf("S" to worksheet("")))
        open(copy)
        rule.waitForIdle()
        assertEquals(listOf(copy), handedOut)
    }

    @Test
    fun hiddenRowsAreNotShownAndTheScreenSaysSo() {
        val rows = """<row r="1"><c r="A1"><v>1</v></c></row><row r="2" hidden="1"><c r="A2"><v>2</v></c></row>
            <row r="3"><c r="A3"><v>3</v></c></row>"""
        open(xlsx(temp("book.xlsx"), listOf("S" to worksheet(rows))))
        waitForCell("Row 3, column A: 3")
        rule.onNodeWithContentDescription("Row 2, column A: 2").assertDoesNotExist()
        rule.onNodeWithText("This sheet has hidden rows or columns.").assertExists()
    }

    // Two runs of a raised "1" and "0" are one power, and what follows does not join it.
    @Test
    fun aRaisedNumberIsReadAsAPower() {
        val up = """<rPr><vertAlign val="superscript"/></rPr>"""
        val cell = """<c r="A1" t="inlineStr"><is><r><t>10</t></r><r>$up<t>1</t></r><r>$up<t>0</t></r><r><t>m</t></r></is></c>"""
        open(xlsx(temp("book.xlsx"), listOf("S" to worksheet("""<row r="1">$cell</row>"""))))
        waitForCell("Row 1, column A: 10^10 m")
    }
}
