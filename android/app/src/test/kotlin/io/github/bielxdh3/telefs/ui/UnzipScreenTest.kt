package io.github.bielxdh3.telefs.ui

import androidx.activity.ComponentActivity
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.FileArchive
import io.github.bielxdh3.telefs.MAX_ZIP_ENTRIES
import io.github.bielxdh3.telefs.Raw
import io.github.bielxdh3.telefs.TreeDrive
import io.github.bielxdh3.telefs.zipFile
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "w360dp-h640dp")
class UnzipScreenTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    private val drive = TreeDrive()
    private val model = AppModel(repository = drive)

    private fun waitFor(text: String) =
        rule.waitUntil { rule.onAllNodesWithText(text).fetchSemanticsNodes().isNotEmpty() }

    @Test
    fun theMarkedEntriesAreExtractedAndTheResultSaysWhich() {
        val zip = zipFile(Raw("a.txt"), Raw("b.txt"))
        val file = drive.put("notes.zip", null, false)
        model.qrScanned()
        model.openDrive(1)
        rule.setContent {
            TeleFsTheme(false) {
                ZipList(model, file, { FileArchive(zip) })
                UnzipDialog(model.unzip)
            }
        }
        waitFor("Extract all")
        rule.onNodeWithText("b.txt").performClick()
        rule.onNodeWithText("Extract selected (1)").performClick()
        waitFor("Extracted: 1")
        rule.onNodeWithText("Folder: notes").assertExists()
        assertEquals(mapOf("notes/b.txt" to "b.txt"), drive.files())
        rule.onNodeWithText("Close").performClick()
        rule.onNodeWithText("Extracted: 1").assertDoesNotExist()
    }

    @Test
    fun aListThatStopsPartWaySaysSo() {
        val zip = zipFile(*Array(MAX_ZIP_ENTRIES + 1) { Raw("f$it", "") })
        val file = drive.put("notes.zip", null, false)
        model.qrScanned()
        model.openDrive(1)
        rule.setContent { TeleFsTheme(false) { ZipList(model, file, { FileArchive(zip) }) } }
        waitFor("Only the first 10000 items are listed.")
    }
}
