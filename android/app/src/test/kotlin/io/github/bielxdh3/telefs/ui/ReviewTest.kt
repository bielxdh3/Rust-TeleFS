package io.github.bielxdh3.telefs.ui

import android.media.MediaPlayer
import android.view.View
import android.view.ViewGroup
import android.widget.VideoView
import androidx.activity.ComponentActivity
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isSelectable
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.unit.Density
import io.github.bielxdh3.telefs.AppLock
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.AppState
import io.github.bielxdh3.telefs.BackupFolder
import io.github.bielxdh3.telefs.Download
import io.github.bielxdh3.telefs.DownloadStatus
import io.github.bielxdh3.telefs.Entry
import io.github.bielxdh3.telefs.PasswordNote
import io.github.bielxdh3.telefs.R
import io.github.bielxdh3.telefs.Screen
import io.github.bielxdh3.telefs.Tab
import io.github.bielxdh3.telefs.Trashed
import java.io.File
import java.time.LocalDate
import java.util.zip.ZipEntry
import java.util.zip.ZipOutputStream
import kotlin.coroutines.CoroutineContext
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineDispatcher
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import org.robolectric.shadows.ShadowMediaPlayer
import org.robolectric.shadows.util.DataSource
import uniffi.telefs_android_bridge.AccountInfo
import uniffi.telefs_android_bridge.Cancellation
import uniffi.telefs_android_bridge.Login
import uniffi.telefs_android_bridge.LoginState
import uniffi.telefs_android_bridge.NoHandle

private class Unasked : Cancellation(NoHandle) {
    override fun close() = Unit
}

/** A sign-in that never answers the first check, which is what a slow network looks like. */
private class Slow : Login(NoHandle) {
    override suspend fun check(cancel: Cancellation): LoginState = CompletableDeferred<LoginState>().await()

    override suspend fun account(cancel: Cancellation) = AccountInfo("Ana", "5511987654321")
}

/** Defects found in the 2.0 review of the screens, their accessibility and their languages. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "en-rUS-w360dp-h640dp")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class ReviewTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    private var held = false
    private val work = object : CoroutineDispatcher() {
        override fun dispatch(context: CoroutineContext, block: Runnable) {
            if (!held) block.run()
        }
    }

    private fun signedInModel() =
        AppModel(login = Slow(), copies = work, newCancellation = { Unasked() })

    private val day = LocalDate.of(2026, 1, 2)
    private val file = Entry(5, "a.txt", null, false, 10, day, false)

    private fun show(content: @Composable () -> Unit) = rule.setContent { TeleFsTheme(false) { content() } }

    private fun watch(model: AppModel, content: @Composable (AppState) -> Unit) {
        var state by mutableStateOf(model.state)
        model.onChange = { state = it }
        show { content(state) }
    }

    /** Twice the font size, as the system's largest setting. */
    private fun large(content: @Composable () -> Unit) = show {
        CompositionLocalProvider(LocalDensity provides Density(LocalDensity.current.density, 2f)) { content() }
    }

    private fun text(id: Int) = rule.activity.getString(id)

    private fun lines(matcher: SemanticsMatcher): Int {
        val results = mutableListOf<TextLayoutResult>()
        rule.onNode(matcher, useUnmergedTree = true).fetchSemanticsNode()
            .config[SemanticsActions.GetTextLayoutResult].action!!(results)
        return results.single().lineCount
    }

    private fun assertWhole(word: String) = assertEquals(word, 1, lines(hasText(word)))

    // Dialogs

    @Test
    @Config(qualifiers = "en-rUS-w640dp-h360dp")
    fun everyPasswordFieldCanBeReachedInLandscape() {
        show { PasswordDialog("Change drive password", "A forgotten password cannot be recovered.", true, { _, _, _ -> }) {} }

        rule.onNodeWithText("Password hint (optional)").performScrollTo().assertIsDisplayed()
    }

    @Test
    @Config(qualifiers = "en-rUS-w640dp-h240dp")
    fun aWarningLongerThanTheScreenScrolls() {
        val warning = List(30) { "Line $it of the warning." }.joinToString("\n")
        show { ConfirmDialog("Background backup", warning, {}) {} }

        rule.onNodeWithText(warning).performScrollTo()
    }

    // Loading

    @Test
    fun aSignInBeingCheckedShowsThatItIsWorking() {
        val model = signedInModel()
        watch(model) { SignInScreen(model, it) }

        rule.runOnUiThread { model.start() }

        rule.onNodeWithTag("waiting").assertExists()
    }

    @Test
    fun aDriveBeingOpenedShowsThatItIsWorking() {
        val model = signedInModel()
        model.qrScanned()
        watch(model) { DrivesScreen(model, it) }

        rule.runOnUiThread {
            held = true
            model.openDrive(model.state.drives.first().id)
        }

        rule.onNodeWithTag("waiting").assertExists()
    }

    // Offline

    @Test
    fun offlineTheCodeStepSaysWhyNothingCanBeSent() {
        show { SignInScreen(AppModel(), AppState(screen = Screen.Code, offline = true)) }

        rule.onNodeWithText(text(R.string.offline_sign_in)).assertExists()
        rule.onNodeWithText("Sign in").assertIsNotEnabled()
    }

    @Test
    fun offlineThePasswordStepSaysWhyNothingCanBeSent() {
        show { SignInScreen(AppModel(), AppState(screen = Screen.Password, offline = true)) }

        rule.onNodeWithText(text(R.string.offline_sign_in)).assertExists()
        rule.onNodeWithText("Sign in").assertIsNotEnabled()
    }

    @Test
    fun offlineNoDriveCanBeAskedFor() {
        show { DrivesScreen(AppModel(), AppState(screen = Screen.Drives, offline = true)) }

        rule.onNodeWithText("Create drive").assertIsNotEnabled()
    }

    @Test
    fun aPasswordThatCannotBeSentSaysItWasNotSaved() {
        val model = signedInModel()
        model.qrScanned()
        model.openDrive(model.state.drives.first().id)
        model.setOffline(true, holdUploads = false)

        model.encryptDrive("abcdef")

        assertEquals(PasswordNote.Failed, model.state.passwordNote)
    }

    // Not by colour alone, and said to TalkBack

    @Test
    fun aChosenRowHasAMarkAndNotOnlyAColour() {
        show { FilesScreen(AppModel(), AppState(screen = Screen.Main, entries = listOf(file), selected = setOf(5))) }

        rule.onNodeWithTag("chosen", useUnmergedTree = true).assertExists()
    }

    @Test
    fun theNumberChosenIsSaidInWords() {
        show { FilesScreen(AppModel(), AppState(screen = Screen.Main, entries = listOf(file), selected = setOf(5))) }

        rule.onNodeWithContentDescription("1 selected").assert(SemanticsMatcher.keyIsDefined(SemanticsProperties.LiveRegion))
    }

    @Test
    fun theChosenCategoryHasAMarkAndNotOnlyAColour() {
        show { GalleryScreen(AppModel(), AppState(screen = Screen.Main)) }

        rule.onNodeWithTag("chip chosen", useUnmergedTree = true).assertExists()
    }

    @Test
    fun eachRestoreButtonNamesItsFile() {
        val bin = listOf(Trashed(1, "Docs/a.txt", 10))
        show { TrashScreen(AppModel(), AppState(screen = Screen.Main, trash = bin, trashRead = true)) }

        rule.onNodeWithContentDescription("Restore a.txt").assertExists()
    }

    @Test
    fun eachOpenButtonNamesItsDownload() {
        val done = Download(1, "a.txt", 10, "content://a", 10, DownloadStatus.Done)
        show { UploadsScreen(AppModel(), AppState(screen = Screen.Main, downloads = listOf(done))) }

        rule.onNodeWithContentDescription("Open a.txt").assertExists()
    }

    @Test
    fun eachBackupRemoveButtonNamesItsFolder() {
        show { BackupSection(listOf(BackupFolder("d", "content://camera", "Camera")), {}, {}) }

        rule.onNodeWithContentDescription("Stop backing up Camera").assertExists()
    }

    @Test
    fun aFolderThatCouldNotBeKeptIsAnnounced() {
        val folder = Entry(1, "Docs", null, true, 0, day, false)
        val state = AppState(
            screen = Screen.Main, entries = listOf(folder, file.copy(parent = 1)), folderId = 1,
            keptFolders = listOf(1), unkept = setOf(5),
        )
        show { FilesScreen(AppModel(), state) }

        rule.onNodeWithText(text(R.string.keep_folder_failed))
            .assert(SemanticsMatcher.keyIsDefined(SemanticsProperties.LiveRegion))
    }

    // A 320 dp screen at twice the font size: no word breaks in the middle

    @Test
    @Config(qualifiers = "pt-rBR-w320dp-h640dp")
    fun theTabsKeepTheirNamesWhole() {
        val model = AppModel()
        model.qrScanned()
        model.openDrive(model.state.drives.first().id)
        large { App(model, model.state, AppLock(false, { false }, { 0 }) {}) { _, _ -> {} } }

        for (tab in listOf(R.string.tab_home, R.string.tab_files, R.string.tab_gallery, R.string.tab_uploads, R.string.tab_settings)) {
            assertEquals(text(tab), 1, lines(hasText(text(tab)) and hasAnyAncestor(isSelectable())))
        }
    }

    @Test
    @Config(qualifiers = "pt-rBR-w320dp-h640dp")
    fun theGalleryTitleIsWholeBesideItsSizeButton() {
        large { GalleryScreen(AppModel(), AppState(screen = Screen.Main)) }

        assertWhole(text(R.string.tab_gallery))
    }

    @Test
    @Config(qualifiers = "pt-rBR-w320dp-h640dp")
    fun theRecycleBinTitleIsWholeBesideItsButton() {
        val bin = listOf(Trashed(1, "a.txt", 10))
        large { TrashScreen(AppModel(), AppState(screen = Screen.Main, trash = bin, trashRead = true)) }

        assertWhole(text(R.string.trash_title))
    }

    @Test
    @Config(qualifiers = "pt-rBR-w320dp-h640dp")
    fun aFolderNameIsWholeBesideItsActions() {
        val folder = Entry(1, "Viagens", null, true, 0, day, false)
        large { FilesScreen(AppModel(), AppState(screen = Screen.Main, entries = listOf(folder), folderId = 1)) }

        assertWhole("Viagens")
    }

    // Languages

    @Test
    @Config(qualifiers = "pt-rBR-w360dp-h640dp")
    fun anEmptyDriveCountsZeroFilesInThePlural() {
        show { FilesScreen(AppModel(), AppState(screen = Screen.Main)) }

        rule.onNodeWithText("0 B em 0 arquivos").assertExists()
    }

    // Viewers

    private fun temp(name: String) = File(rule.activity.cacheDir, "shared/review/$name").apply { parentFile!!.mkdirs() }

    private fun zip(entries: Int) = temp("$entries.zip").also { file ->
        ZipOutputStream(file.outputStream()).use { out ->
            repeat(entries) { out.putNextEntry(ZipEntry("$it.txt")) }
        }
    }

    private fun waitFor(text: String) =
        rule.waitUntil(5_000) { rule.onAllNodesWithText(text).fetchSemanticsNodes().isNotEmpty() }

    @Test
    fun anEmptyZipSaysThereIsNothing() {
        val copy = zip(0)
        show { ViewerScreen(AppModel(), copy) }

        waitFor(text(R.string.gallery_empty))
    }

    @Test
    fun aZipTooLongToListSaysItIsCut() {
        val copy = zip(1001)
        show { ViewerScreen(AppModel(), copy) }

        waitFor(text(R.string.text_cut))
    }

    private fun video(view: View): VideoView? = view as? VideoView
        ?: (view as? ViewGroup)?.let { group -> (0 until group.childCount).firstNotNullOfOrNull { video(group.getChildAt(it)) } }

    @Test
    fun theScreenStaysOnWhileSomethingPlays() {
        val clip = temp("clip.mp4").apply { writeText("x") }
        ShadowMediaPlayer.addMediaInfo(DataSource.toDataSource(clip.path), ShadowMediaPlayer.MediaInfo(60_000, 0))
        show { ViewerScreen(AppModel(), clip) }
        lateinit var player: VideoView
        rule.runOnUiThread {
            player = video(rule.activity.window.decorView)!!
            shadowOf(player).onPreparedListener.onPrepared(MediaPlayer().apply { setDataSource(clip.path); prepare() })
        }

        rule.onNodeWithContentDescription("Play").performClick()
        rule.runOnIdle { assertEquals(true, player.keepScreenOn) }

        rule.onNodeWithContentDescription("Pause").performClick()
        rule.runOnIdle { assertEquals(false, player.keepScreenOn) }
    }
}
