package io.github.bielxdh3.telefs.ui

import androidx.activity.ComponentActivity
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.AppState
import io.github.bielxdh3.telefs.Entry
import io.github.bielxdh3.telefs.FileNote
import io.github.bielxdh3.telefs.R
import io.github.bielxdh3.telefs.Screen
import java.time.LocalDate
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import uniffi.telefs_android_bridge.CodeDelivery

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "w360dp-h640dp")
class Pr39FindingsTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    private fun text(id: Int) = rule.activity.getString(id)

    private fun code(delivery: CodeDelivery, expected: Int) {
        val state = AppState(screen = Screen.Code, codeDelivery = delivery)
        rule.setContent { TeleFsTheme(false) { SignInScreen(AppModel(), state) } }
        rule.onNodeWithText(text(expected)).assertExists()
    }

    @Test
    fun aCodeSentByEmailSaysSo() = code(CodeDelivery.EMAIL, R.string.code_email)

    @Test
    fun aCodeSentBySmsSaysSo() = code(CodeDelivery.SMS, R.string.code_sms)

    @Test
    fun aCodeToldInACallSaysSo() = code(CodeDelivery.CALL, R.string.code_call)

    @Test
    fun theCodeForANewLoginEmailSaysItWentToTheEmail() = code(CodeDelivery.EMAIL_SETUP_SENT, R.string.code_email)

    @Test
    fun anAccountThatNeedsALoginEmailIsToldWhereToAddIt() =
        code(CodeDelivery.EMAIL_SETUP, R.string.code_email_setup)

    private val date = LocalDate.of(2026, 1, 2)
    private val photo = Entry(5, "beach.jpg", null, false, 10, date, false)

    @Test
    fun aTileWithNoThumbnailShowsTheName() {
        val video = Entry(6, "party.mp4", null, false, 10, date, false)
        val state = AppState(screen = Screen.Main, entries = listOf(photo, video))
        rule.setContent { TeleFsTheme(false) { GalleryScreen(AppModel(), state) } }

        rule.onNodeWithText("beach.jpg", useUnmergedTree = true).assertExists()
        rule.onNodeWithText("party.mp4", useUnmergedTree = true).assertExists()
    }

    @Test
    fun openingAFileShowsProgressAndCannotBeAskedAgain() {
        val state = AppState(screen = Screen.Main, entries = listOf(photo), fileId = 5, opening = true)
        rule.setContent { TeleFsTheme(false) { FileScreen(AppModel(), state) } }

        rule.onNodeWithText(text(R.string.open_file)).assertIsNotEnabled()
        rule.onNodeWithTag("opening").assertExists()
    }

    @Test
    fun aFailedOpenDoesNotTalkAboutSharing() {
        val state = AppState(screen = Screen.Main, entries = listOf(photo), fileId = 5, handOutNote = FileNote.OpenFailed)
        rule.setContent { TeleFsTheme(false) { FileScreen(AppModel(), state) } }

        rule.onNodeWithText(text(R.string.note_open_failed)).assertExists()
        rule.onNodeWithText(text(R.string.note_share_failed)).assertDoesNotExist()
    }
}
