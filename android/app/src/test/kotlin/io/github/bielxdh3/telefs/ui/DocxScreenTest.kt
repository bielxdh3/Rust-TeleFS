package io.github.bielxdh3.telefs.ui

import android.content.Intent
import androidx.activity.ComponentActivity
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.hasScrollToIndexAction
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.performScrollToIndex
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import io.github.bielxdh3.telefs.AppLock
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.Tab
import io.github.bielxdh3.telefs.p
import io.github.bielxdh3.telefs.writeDocx
import java.io.File
import kotlinx.coroutines.test.StandardTestDispatcher
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/** A Word document is read in the app when the person has no other app for it. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "w360dp-h640dp")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class DocxScreenTest {
    @get:Rule
    // The document is read on another thread. Effects are queued for the test's own, as the screen's
    // thread does on a phone; by default they go on, and measure, on the reader's.
    val rule = createAndroidComposeRule<ComponentActivity>(StandardTestDispatcher())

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

    private fun shows(text: String) =
        rule.waitUntil { rule.onAllNodesWithText(text).fetchSemanticsNodes().isNotEmpty() }

    @Test
    fun theDocumentIsShownAndItsHeadingsAreHeadings() {
        open(writeDocx(temp("letter.docx"), p("Chapter", """<w:outlineLvl w:val="0"/>""") + p("Dear reader")))
        shows("Dear reader")
        rule.onNodeWithText("Chapter").assert(SemanticsMatcher.keyIsDefined(SemanticsProperties.Heading))
        assertEquals(emptyList<File>(), handedOut)
    }

    @Test
    fun aLinkShowsItsAddressBeforeItOpens() {
        val address = "https://example.org/page"
        open(
            writeDocx(
                temp("links.docx"),
                """<w:p><w:hyperlink r:id="a"><w:r><w:t>the site</w:t></w:r></w:hyperlink></w:p>""",
                rels = """<Relationship Id="a" Target="$address" TargetMode="External"/>""",
            ),
        )
        shows("the site")
        rule.onNodeWithText("the site").performClick()
        rule.onNodeWithText(address).assertExists()
        assertNull(shadowOf(rule.activity).nextStartedActivity)
        rule.onNodeWithText("Open").performClick()
        rule.waitForIdle()
        val started = shadowOf(rule.activity).nextStartedActivity
        assertEquals(Intent.ACTION_VIEW, started.action)
        assertEquals(address, started.dataString)
    }

    @Test
    fun anOldWordFileSaysItCannotBeShown() {
        open(temp("old.doc").apply { writeText("not a zip") })
        shows("This file cannot be shown here.")
        assertEquals(emptyList<File>(), handedOut)
    }

    @Test
    fun aLongDocumentDrawsOnlyWhatIsInSight() {
        open(writeDocx(temp("long.docx"), (1..3000).joinToString("") { p("line $it") }))
        shows("line 1")
        rule.onNodeWithText("line 3000").assertDoesNotExist()
    }

    @Test
    fun turningThePhoneKeepsThePlaceAndBackClosesTheDocument() {
        val restoration = StateRestorationTester(rule)
        open(writeDocx(temp("long.docx"), (1..3000).joinToString("") { p("line $it") }), restoration::setContent)
        shows("line 1")
        rule.onNode(hasScrollToIndexAction()).performScrollToIndex(2000)
        restoration.emulateSavedInstanceStateRestore()
        shows("line 2001")
        rule.onNodeWithContentDescription("Back").performClick()
        rule.waitForIdle()
        assertNull(model.state.viewer)
    }

    @Test
    fun aDocumentWithADefaultAppIsHandedToIt() {
        model.hasDefaultApp = { true }
        val copy = writeDocx(temp("letter.docx"), p("x"))
        open(copy)
        rule.waitForIdle()
        assertEquals(listOf(copy), handedOut)
    }

    @Test
    fun aMarkStaysWhereSomethingIsLeftOut() {
        open(
            writeDocx(
                temp("chart.docx"),
                """<w:p><w:r><w:drawing xmlns:c="c"><c:chart/></w:drawing></w:r></w:p>""",
            ),
        )
        shows("[Chart not shown]")
    }
}
