package io.github.bielxdh3.telefs

import androidx.activity.ComponentActivity
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import io.github.bielxdh3.telefs.ui.BackupSection
import io.github.bielxdh3.telefs.ui.TeleFsTheme
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "en-rUS-w360dp-h640dp")
class BackupSectionTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    private val stopped = mutableListOf<String>()
    private var choosing = 0

    private fun show(folders: List<BackupFolder>) = rule.setContent {
        TeleFsTheme(false) { BackupSection(folders, { choosing++ }, { stopped += it }) }
    }

    @Test
    fun withNothingChosenItSaysItIsOff() {
        show(emptyList())

        rule.onNodeWithText("Off. Choose a folder to start.").assertExists()
        rule.onNodeWithText("Choose folder").performClick()
        assertEquals(1, choosing)
    }

    @Test
    fun aFolderThatCannotBeReadSaysSo() {
        rule.setContent {
            TeleFsTheme(false) {
                BackupSection(
                    listOf(BackupFolder("d", "content://camera", "Camera")),
                    {},
                    {},
                    unreadable = setOf("content://camera"),
                )
            }
        }

        rule.onNodeWithText("Cannot read this folder. Choose it again.").assertExists()
    }

    @Test
    fun noParagraphStaysOnTheScreen() {
        show(listOf(BackupFolder("d", "content://camera", "Camera")))

        rule.onNodeWithText("never deletes", substring = true).assertDoesNotExist()
    }

    @Test
    fun backgroundBackupWarnsOnlyWhenBeingTurnedOn() {
        val asked = mutableListOf<Boolean>()
        var on by mutableStateOf(false)
        rule.setContent {
            TeleFsTheme(false) {
                BackupSection(emptyList(), {}, {}, background = on) {
                    asked += it
                    on = it
                }
            }
        }

        rule.onNodeWithText("battery", substring = true).assertDoesNotExist()
        rule.onNodeWithText("Background backup").performClick()
        rule.onNodeWithText("battery", substring = true).assertExists()
        assertEquals(emptyList<Boolean>(), asked)
        rule.onNodeWithText("Turn on").performClick()
        rule.onNodeWithText("battery", substring = true).assertDoesNotExist()

        rule.onNodeWithText("Background backup").performClick()

        rule.onNodeWithText("battery", substring = true).assertDoesNotExist()
        assertEquals(listOf(true, false), asked)
    }

    @Test
    fun aFolderIsDroppedOnlyAfterConfirming() {
        show(listOf(BackupFolder("d", "content://camera", "Camera")))

        rule.onNodeWithText("Remove").performClick()
        assertEquals(emptyList<String>(), stopped)
        rule.onNodeWithText("Stop backing up").performClick()

        assertEquals(listOf("content://camera"), stopped)
    }
}
