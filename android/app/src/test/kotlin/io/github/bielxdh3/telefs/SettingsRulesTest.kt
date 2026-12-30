package io.github.bielxdh3.telefs

import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.runtime.Composable
import androidx.compose.ui.test.assertTextContains
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTextReplacement
import io.github.bielxdh3.telefs.ui.BackupSection
import io.github.bielxdh3.telefs.ui.SettingsScreen
import io.github.bielxdh3.telefs.ui.TeleFsTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "en-rUS-w360dp-h640dp")
class SettingsRulesTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    private val prefs get() = rule.activity.getSharedPreferences(MainActivity.PREFS, 0)

    @Before
    fun clear() {
        prefs.edit().clear().commit()
    }

    /** A real drive's settings: the model underneath is the demonstration, which stores nothing. */
    private val screen: @Composable () -> Unit = {
        val state = AppState(screen = Screen.Main, tab = Tab.Settings, drive = Drive(1, "Drive"))
        TeleFsTheme(false) {
            SettingsScreen(AppModel(), state, "", {}, AppLock(false, { true }, { 0 }) {}) { _, _ -> {} }
        }
    }

    private fun openAdvanced() {
        if (rule.onAllNodesWithText("Advanced").fetchSemanticsNodes().isNotEmpty()) {
            rule.onNodeWithText("Advanced").performScrollTo().performClick()
        }
    }

    @Test
    fun theCacheIsUnderAdvancedWhichStartsClosed() {
        rule.setContent(screen)

        rule.onNodeWithText("Cache for opening files (on disk)").assertDoesNotExist()
        rule.onNodeWithText("Clear cache").assertDoesNotExist()
        rule.onNodeWithText("Advanced").performScrollTo().performClick()
        rule.onNodeWithText("Cache for opening files (on disk)").assertExists()
        rule.onNodeWithText("Clear cache").assertExists()
    }

    // Turning the phone is not the end of typing: a "1" on the way to "16" must not shrink the cache.
    @Test
    fun aHalfTypedCacheSizeSurvivesARotationWithoutBeingApplied() {
        rule.setContent(screen)
        openAdvanced()
        rule.onNode(hasSetTextAction()).performScrollTo().performTextReplacement("1")

        rule.activityRule.scenario.recreate()
        rule.activityRule.scenario.onActivity { it.setContent(content = screen) }
        rule.waitForIdle()

        assertEquals(false, prefs.contains(MainActivity.CACHE_GB))
        rule.onNode(hasSetTextAction()).assertTextContains("1")
    }

    @Test
    fun thePasswordDialogStaysThroughARotation() {
        val restoration = StateRestorationTester(rule)
        restoration.setContent(screen)
        rule.onNodeWithText("Add a password").performScrollTo().performClick()

        restoration.emulateSavedInstanceStateRestore()

        rule.onNodeWithText("New password (6 or more)").assertExists()
    }

    @Test
    fun theQuestionBeforeMovingABackupStaysThroughARotation() {
        val restoration = StateRestorationTester(rule)
        restoration.setContent {
            TeleFsTheme(false) { BackupSection(listOf(BackupFolder("d", "content://camera", "Camera")), {}, {}) }
        }
        rule.onNodeWithText("Delete from phone after sending").performClick()

        restoration.emulateSavedInstanceStateRestore()

        rule.onNodeWithText("Files are deleted from this phone once the drive has them.").assertExists()
    }

    @Test
    fun theQuestionBeforeStoppingABackupStaysThroughARotation() {
        val restoration = StateRestorationTester(rule)
        restoration.setContent {
            TeleFsTheme(false) { BackupSection(listOf(BackupFolder("d", "content://camera", "Camera")), {}, {}) }
        }
        rule.onNodeWithText("Remove").performClick()

        restoration.emulateSavedInstanceStateRestore()

        rule.onNodeWithText("Stop backing up Camera?").assertExists()
    }

    // The switch "show the recycle bin as a folder" can be turned off while that folder is open.
    @Test
    fun hidingTheFolderThatIsOpenGoesBackToTheTop() {
        var hidden = false
        val fake = FakeRepository()
        val repository = object : Repository by fake {
            override val entries get() = fake.entries.filterNot { hidden && it.isFolder && it.name == "Fotos" }
        }
        val model = AppModel(repository)
        model.qrScanned()
        model.openDrive(model.state.drives.first { !it.encrypted }.id)
        model.open(model.state.visible().first { it.name == "Fotos" }.id)

        hidden = true
        model.refreshDrive()

        assertNull(model.state.folderId)
    }
}
