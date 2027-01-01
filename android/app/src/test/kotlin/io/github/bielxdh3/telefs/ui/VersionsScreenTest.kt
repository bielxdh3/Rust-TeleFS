package io.github.bielxdh3.telefs.ui

import android.content.Context
import androidx.activity.ComponentActivity
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsOff
import androidx.compose.ui.test.assertIsOn
import androidx.compose.ui.test.assertTextContains
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isToggleable
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performImeAction
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTextReplacement
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import io.github.bielxdh3.telefs.AppLock
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.FakeRepository
import io.github.bielxdh3.telefs.MainActivity
import io.github.bielxdh3.telefs.Repository
import io.github.bielxdh3.telefs.Tab
import io.github.bielxdh3.telefs.Version
import io.github.bielxdh3.telefs.VersionRules
import io.github.bielxdh3.telefs.formatSize
import java.util.Locale
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import uniffi.telefs_android_bridge.BridgeException

/** The settings of earlier versions and the lists of them, over the in-memory repository. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "en-rUS-w360dp-h640dp")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class VersionsScreenTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    private val fake = FakeRepository()
    private var broken = ""

    private val repository: Repository = object : Repository by fake {
        private fun check(what: String) {
            if (broken == what) throw IllegalStateException(what)
        }

        override fun held(): Repository = this
        override fun setVersionRules(rules: VersionRules) {
            check("save")
            fake.setVersionRules(rules)
        }
        override fun versions(file: Int): List<Version> {
            check("read")
            return fake.versions(file)
        }
        override fun restoreVersion(version: Int) {
            check("restore")
            if (broken == "unconfirmed") throw BridgeException.Failed("already_exists", null)
            fake.restoreVersion(version)
        }
        override fun deleteVersion(version: Int) {
            check("delete")
            fake.deleteVersion(version)
        }
    }

    private fun show(model: AppModel, fontScale: Float = 1f) {
        model.qrScanned()
        model.openDrive(1)
        var state by mutableStateOf(model.state)
        model.onChange = { state = it }
        rule.setContent {
            CompositionLocalProvider(LocalDensity provides Density(LocalDensity.current.density, fontScale)) {
                App(model, state, AppLock(false, { false }, { 0 }) {}) { _, _ -> {} }
            }
        }
    }

    private fun settings(repository: Repository = this.repository): AppModel {
        val model = AppModel(repository)
        show(model)
        rule.runOnUiThread { model.select(Tab.Settings) }
        return model
    }

    private fun file(id: Int, repository: Repository = this.repository): AppModel {
        val model = AppModel(repository)
        show(model)
        rule.runOnUiThread {
            model.select(Tab.Files)
            model.openFile(id)
        }
        return model
    }

    private fun versionsOfTheSheet(): AppModel {
        val model = file(7)
        rule.onNodeWithContentDescription("Versions").performClick()
        return model
    }

    private fun switch(label: String) = rule.onNode(isToggleable() and hasText(label))

    private fun field(label: String) = rule.onNode(hasSetTextAction() and hasText(label))

    private fun type(label: String, value: String) {
        field(label).performScrollTo().performTextReplacement(value)
        field(label).performImeAction()
    }

    private fun turnOn() {
        switch("Keep earlier versions").performScrollTo().performClick()
        rule.onNodeWithText("Turn on").performClick()
    }

    private fun buttons(action: String) =
        rule.onAllNodesWithContentDescription("$action Orçamento 2027.xlsx from", substring = true)

    @Test
    fun theSwitchIsOffAndTurningItOnWarnsFirst() {
        settings()
        switch("Keep earlier versions").performScrollTo().assertIsOff()
        rule.onNodeWithText("Versions per file").assertDoesNotExist()

        switch("Keep earlier versions").performClick()

        rule.onNodeWithText("fill up fast", substring = true).assertExists()
        assertEquals(VersionRules(), fake.versionRules())

        rule.onNodeWithText("Turn on").performClick()

        assertEquals(VersionRules(on = true), fake.versionRules())
        field("Versions per file").assertTextContains("20")
        field("Minutes between versions").assertTextContains("5")
        field("Days to keep them").assertTextContains("30")
    }

    @Test
    fun eachRuleHasItsOwnControl() {
        settings()
        turnOn()

        type("Versions per file", "7")
        type("Minutes between versions", "0")
        type("Days to keep them", "90")
        type("Most space in MB (empty: no limit)", "100")
        switch("Count renames").performScrollTo().performClick()

        assertEquals(
            VersionRules(on = true, perFile = 7, minutesApart = 0, days = 90, maxBytes = 100L shl 20, countRenames = true),
            fake.versionRules(),
        )
        type("Most space in MB (empty: no limit)", "")
        assertEquals(null, fake.versionRules().maxBytes)
    }

    @Test
    fun aNumberStillBeingTypedOrOutOfRangeIsNotSaved() {
        settings()
        turnOn()

        // On the way to 15, 1 must not prune anything.
        field("Versions per file").performScrollTo().performTextReplacement("1")
        assertEquals(20, fake.versionRules().perFile)

        type("Days to keep them", "0")
        assertEquals(30, fake.versionRules().days)
        field("Days to keep them").assertTextContains("30")
    }

    @Test
    fun theWholeDriveUntilFoldersAreChosen() {
        settings()
        turnOn()
        rule.onNodeWithText("Whole drive").assertExists()

        rule.onNodeWithText("Folders").performScrollTo().performClick()
        switch("Fotos").performClick()
        switch("Projetos").performClick()
        rule.onNodeWithText("Done").performClick()

        assertEquals(listOf(1, 3), fake.versionRules().folders)
        rule.onNodeWithText("Fotos, Projetos").assertExists()
    }

    /**
     * The engine still holds a chosen folder that is in the recycle bin, and keeps versions only under
     * where it was: such a folder is not among the listed ones, and that is not the whole drive.
     */
    @Test
    fun aChosenFolderInTheRecycleBinIsNotTheWholeDrive() {
        fake.setVersionRules(VersionRules(on = true, folders = listOf(99)))
        settings()
        rule.onNodeWithText("Whole drive").assertDoesNotExist()
        rule.onNodeWithText("Folder in the recycle bin").performScrollTo().assertExists()

        rule.onNodeWithText("Folders").performScrollTo().performClick()
        switch("Folder in the recycle bin").performScrollTo().assertIsOn().performClick()
        rule.onNodeWithText("Done").performClick()

        assertEquals(emptyList<Int>(), fake.versionRules().folders)
        rule.onNodeWithText("Whole drive").assertExists()
    }

    @Test
    fun theAdvancedPartIsAllOff() {
        settings()
        turnOn()
        rule.onNodeWithText("Include .log files").assertDoesNotExist()

        rule.onNodeWithText("Advanced").performScrollTo().performClick()

        switch("Include .log files").performScrollTo().assertIsOff().performClick()
        assertEquals(setOf("tmp", "temp"), fake.versionRules().ignored)
        switch("Include .tmp and .temp files").performScrollTo().assertIsOff().performClick()
        assertEquals(emptySet<String>(), fake.versionRules().ignored)
        switch("Show the size difference").performScrollTo().assertIsOff().performClick().assertIsOn()
    }

    @Test
    fun aRuleThatCouldNotBeSavedSaysSoAndStaysAsItWas() {
        broken = "save"
        settings()

        turnOn()

        rule.onNodeWithText("Not saved. Try again.").assertExists()
        switch("Keep earlier versions").assertIsOff()
    }

    @Test
    fun aFilesMenuOpensItsVersionsWithoutTheDifference() {
        versionsOfTheSheet()

        rule.onNodeWithText("Versions of Orçamento 2027.xlsx").assertExists()
        buttons("Restore").assertCountEquals(3)
        buttons("Delete").assertCountEquals(3)
        rule.onAllNodes(hasText(formatSize(91_000, Locale.US), substring = true)).onFirst().assertExists()
        rule.onNodeWithText("+${formatSize(3_000, Locale.US)}").assertDoesNotExist()
    }

    @Test
    fun theDifferenceHasASignAndASpokenText() {
        rule.activity.getSharedPreferences(MainActivity.PREFS, Context.MODE_PRIVATE)
            .edit().putBoolean("version_diff", true).commit()

        versionsOfTheSheet()

        rule.onNodeWithText("+${formatSize(3_000, Locale.US)}").assertExists()
        rule.onNodeWithText("\u2212${formatSize(2_000, Locale.US)}").assertExists()
        rule.onNodeWithContentDescription("${formatSize(3_000, Locale.US)} more than the version before").assertExists()
        rule.onNodeWithContentDescription("${formatSize(2_000, Locale.US)} less than the version before").assertExists()
    }

    @Test
    fun restoringAsksFirstAndTodaysContentBecomesAVersion() {
        versionsOfTheSheet()

        buttons("Restore").onFirst().performClick()
        rule.onNodeWithText("Restore this version?").assertExists()
        assertEquals(3, fake.versions(7).size)
        rule.onNodeWithTag("confirm").performClick()

        assertEquals(4, fake.versions(7).size)
        assertEquals(94_200L, fake.versions(7).first().size)
        buttons("Restore").assertCountEquals(4)
    }

    @Test
    fun deletingAsksFirst() {
        versionsOfTheSheet()

        buttons("Delete").onFirst().performClick()
        rule.onNodeWithText("Delete this version?").assertExists()
        rule.onNodeWithText("Cancel").performClick()
        assertEquals(3, fake.versions(7).size)

        buttons("Delete").onFirst().performClick()
        rule.onNodeWithTag("confirm").performClick()

        assertEquals(2, fake.versions(7).size)
        buttons("Delete").assertCountEquals(2)
    }

    @Test
    fun aRestoreOrDeleteTheRepositoryRefusesIsSaid() {
        versionsOfTheSheet()

        broken = "restore"
        buttons("Restore").onFirst().performClick()
        rule.onNodeWithTag("confirm").performClick()
        rule.onNodeWithText("Not restored. Try again.").assertExists()

        broken = "delete"
        buttons("Delete").onFirst().performClick()
        rule.onNodeWithTag("confirm").performClick()
        rule.onNodeWithText("Not deleted. Try again.").assertExists()
        assertEquals(3, fake.versions(7).size)
    }

    @Test
    fun aRestoreOverChangesNotSentYetIsExplained() {
        versionsOfTheSheet()
        broken = "unconfirmed"

        buttons("Restore").onFirst().performClick()
        rule.onNodeWithTag("confirm").performClick()

        rule.onNodeWithText("This file has changes still to upload. Restore after they are sent.").assertExists()
        assertEquals(3, fake.versions(7).size)
    }

    @Test
    fun aListThatCouldNotBeReadOffersToTryAgain() {
        broken = "read"
        versionsOfTheSheet()
        rule.onNodeWithText("read the versions", substring = true).assertExists()
        rule.onNodeWithText("No earlier versions.").assertDoesNotExist()

        broken = ""
        rule.onNodeWithText("Try again").performClick()

        buttons("Restore").assertCountEquals(3)
    }

    @Test
    fun aFileWithNoneSaysSo() {
        file(8)
        rule.onNodeWithContentDescription("Versions").performClick()

        rule.onNodeWithText("No earlier versions.").assertExists()
    }

    @Test
    fun earlierVersionsAreBesideTheRecycleBin() {
        val model = settings()

        rule.onNodeWithText("Earlier versions").performScrollTo().performClick()
        rule.onNodeWithText("Contrato aluguel.pdf").assertExists()
        buttons("Restore").assertCountEquals(3)
        rule.onNodeWithContentDescription("Back").performClick()

        rule.runOnUiThread { model.openTrash() }
        rule.onNodeWithText("Earlier versions").performClick()
        rule.onNodeWithText("Contrato aluguel.pdf").assertExists()
    }

    @Test
    fun aDriveWhoseEngineIsNotConnectedShowsNothingOfIt() {
        val without = object : Repository {
            override val drives = fake.drives
            override val entries = fake.entries
        }
        val model = settings(without)
        rule.onNodeWithText("Keep earlier versions").assertDoesNotExist()
        rule.onNodeWithText("Earlier versions").assertDoesNotExist()

        rule.runOnUiThread {
            model.select(Tab.Files)
            model.openFile(7)
        }
        rule.onNodeWithContentDescription("Versions").assertDoesNotExist()

        rule.runOnUiThread { model.openTrash() }
        rule.onNodeWithText("Earlier versions").assertDoesNotExist()
    }

    @Test
    @Config(qualifiers = "en-rUS-w320dp-h640dp")
    fun atTwiceTheFontSizeTheTwoActionsStack() {
        val model = AppModel(repository)
        show(model, fontScale = 2f)
        rule.runOnUiThread {
            model.select(Tab.Files)
            model.openFile(7)
        }
        rule.onNodeWithContentDescription("Versions").performClick()

        val restore = buttons("Restore").onFirst().assertIsDisplayed().getUnclippedBoundsInRoot()
        val delete = buttons("Delete").onFirst().performScrollTo().getUnclippedBoundsInRoot()

        assertTrue(delete.top >= restore.bottom)
        assertTrue(delete.right <= 320.dp)
    }
}
