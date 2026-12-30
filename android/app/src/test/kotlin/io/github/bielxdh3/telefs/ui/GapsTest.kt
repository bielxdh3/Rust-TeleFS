package io.github.bielxdh3.telefs.ui

import androidx.activity.ComponentActivity
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.AppState
import io.github.bielxdh3.telefs.FakeRepository
import io.github.bielxdh3.telefs.R
import io.github.bielxdh3.telefs.Screen
import io.github.bielxdh3.telefs.Upload
import io.github.bielxdh3.telefs.UploadStatus
import java.time.LocalDate
import java.util.Locale
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/** What the screens still differed from the approved mockup in, and the drives found in the account. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "en-rUS-w360dp-h640dp")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class GapsTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    private val model = AppModel()

    private fun show(initial: AppState = model.state, content: @Composable (AppState) -> Unit) {
        var state by mutableStateOf(initial)
        model.onChange = { state = it }
        rule.setContent { TeleFsTheme(false) { content(state) } }
    }

    private fun text(id: Int, vararg args: Any) = rule.activity.getString(id, *args)

    private fun says(value: String) = rule.onNodeWithText(value).assertExists()

    private fun signIn() {
        model.qrScanned()
        model.openDrive(model.state.drives.first().id)
    }

    @Test
    fun aDriveFoundInTheAccountIsAddedFromTheList() {
        model.qrScanned()
        show { DrivesScreen(model, it) }
        says("Found in your account")

        rule.onNodeWithText("TeleFS - Casa").performScrollTo().performClick()
        rule.waitForIdle()

        assertEquals(Screen.Main, model.state.screen)
        assertEquals("TeleFS - Casa", model.state.drive?.name)
    }

    @Test
    fun aDriveWithoutAPasswordSaysSo() {
        model.qrScanned()
        show { DrivesScreen(model, it) }
        says("No password")
    }

    @Test
    fun thePasswordStepUsesTheMockupsWords() {
        model.sendCode("11987654321")
        model.submitCode(FakeRepository.CODE)
        show { SignInScreen(model, it) }
        says("Enter your password")
    }

    @Test
    fun theQrStepIsNamedAfterTheCode() {
        model.useQr()
        show { SignInScreen(model, it) }
        says("Sign in with a QR code")
    }

    @Test
    fun theTotalCountsTheFiles() {
        signIn()
        show { FilesScreen(model, it) }
        val files = model.state.entries.filter { !it.isFolder }
        says("${io.github.bielxdh3.telefs.formatSize(files.sumOf { it.size }, Locale.US)} in ${files.size} files")
    }

    @Test
    fun anEmptyFolderKeepsTheSearchButHasNoTotal() {
        signIn()
        model.open(3)
        show { FilesScreen(model, it) }
        says(text(R.string.folder_empty))
        rule.onNode(hasSetTextAction()).assertExists()
        rule.onNodeWithText(" files", substring = true).assertDoesNotExist()
        says(text(R.string.upload))
    }

    @Test
    fun noTimeLeftIsShownOnlyTheSpeed() {
        signIn()
        val upload = Upload(1, "VID_1.mp4", null, 1000L shl 20, 100L shl 20, UploadStatus.Uploading, 10)
        show(model.state.copy(uploads = listOf(upload))) { UploadsScreen(model, it) }
        rule.onNodeWithText("/s", substring = true).assertExists()
        rule.onNodeWithText("min left", substring = true).assertDoesNotExist()
    }

    @Test
    fun aLongQueueDrawsOnlyWhatIsNearTheScreen() {
        signIn()
        val uploads = List(500) { Upload(it + 1, "file$it.bin", null, 1L shl 20, 0, UploadStatus.Queued) }
        show(model.state.copy(uploads = uploads)) { UploadsScreen(model, it) }

        rule.onNodeWithText("file1.bin").assertExists()
        rule.onNodeWithText("file499.bin").assertDoesNotExist()
    }

    @Test
    fun recentDatesAreSaidInWords() {
        val today = LocalDate.of(2026, 12, 24)
        fun said(date: LocalDate) = dayText(date, today, Locale.US, "Today", "Yesterday")
        assertEquals("Today", said(today))
        assertEquals("Yesterday", said(today.minusDays(1)))
        assertEquals("Dec 21", said(today.minusDays(3)))
        assertEquals("Dec 24, 2025", said(today.minusYears(1)))
    }
}
