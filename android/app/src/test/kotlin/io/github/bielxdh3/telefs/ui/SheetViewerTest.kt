package io.github.bielxdh3.telefs.ui

import androidx.activity.ComponentActivity
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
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
}
