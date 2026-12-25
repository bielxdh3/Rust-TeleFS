package io.github.bielxdh3.telefs.ui

import android.app.Notification
import android.app.NotificationManager
import android.content.Intent
import android.content.pm.ApplicationInfo
import android.os.Looper
import androidx.activity.ComponentActivity
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithText
import io.github.bielxdh3.telefs.AppLock
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.AppState
import io.github.bielxdh3.telefs.FakeRepository
import io.github.bielxdh3.telefs.R
import io.github.bielxdh3.telefs.Repository
import io.github.bielxdh3.telefs.Tab
import io.github.bielxdh3.telefs.addUpload
import io.github.bielxdh3.telefs.upload.FakeUploadExecutor
import io.github.bielxdh3.telefs.upload.PAUSE
import io.github.bielxdh3.telefs.upload.UploadHost
import io.github.bielxdh3.telefs.upload.UploadService
import kotlinx.coroutines.Dispatchers
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/** What tells a demonstration apart from the real thing, and that it goes with the fakes. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "w360dp-h640dp")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class DemoTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    private val executor = FakeUploadExecutor(step = 1L shl 40) {}

    /** The invented data, as a repository that does not call itself a demonstration. */
    private val real = object : Repository {
        private val data = FakeRepository()
        override val drives = data.drives
        override val entries = data.entries
    }

    private fun model(repository: Repository = FakeRepository()) = AppModel(repository, executor)

    private fun show(model: AppModel, content: @Composable (AppState) -> Unit) {
        var state by mutableStateOf(model.state)
        model.onChange = { state = it }
        rule.setContent { TeleFsTheme(false) { content(state) } }
    }

    private fun app(model: AppModel) = show(model) { App(model, it, AppLock(false, { false }, { 0 }) {}) { _, _ -> {} } }

    private fun signIn(model: AppModel) {
        model.qrScanned()
        model.openDrive(model.state.drives.first().id)
    }

    private fun text(id: Int, vararg args: Any) = rule.activity.getString(id, *args)

    private fun count(id: Int) = rule.onAllNodesWithText(text(id), substring = true).fetchSemanticsNodes().size

    @Test
    fun theNoticeIsOnEveryScreen() {
        val model = model()
        app(model)
        fun check() = rule.onNodeWithText(text(R.string.demo_notice)).assertExists()
        check()
        model.usePhone()
        check()
        model.qrScanned()
        check()
        model.openDrive(model.state.drives.first().id)
        check()
        model.select(Tab.Uploads)
        check()
        model.select(Tab.Settings)
        check()
        model.signOut()
        check()
    }

    @Test
    fun aRepositoryThatIsNotADemoShowsNoNotice() {
        val model = model(real)
        app(model)
        assertEquals(0, count(R.string.demo_notice))
        // True only of a real session.
        rule.onNodeWithText(text(R.string.session_stays)).assertExists()
        signIn(model)
        assertEquals(0, count(R.string.demo_notice))
    }

    @Test
    fun theDemoPromisesNoSession() {
        app(model())
        assertEquals(0, count(R.string.session_stays))
    }

    @Test
    fun theDemoNoteOfSignInIsAboveTheField() {
        val model = model()
        model.usePhone()
        show(model) { SignInScreen(model, it) }
        fun above(id: Int, vararg args: Any) = assertTrue(
            rule.onNodeWithText(text(id, *args)).getUnclippedBoundsInRoot().bottom <=
                rule.onNode(hasSetTextAction()).getUnclippedBoundsInRoot().top,
        )
        above(R.string.demo_phone)
        model.sendCode("11987654321")
        above(R.string.demo_code, FakeRepository.CODE)
        model.submitCode(FakeRepository.CODE)
        above(R.string.demo_password)
    }

    @Test
    fun aFinishedUploadIsNotCalledSent() {
        val model = model()
        signIn(model)
        model.addUpload()
        executor.step()
        model.tick()
        model.select(Tab.Uploads)
        app(model)
        assertTrue(count(R.string.demo_not_sent) > 0)
        assertEquals(0, rule.onAllNodesWithText(text(R.string.status_done), substring = true).fetchSemanticsNodes().size)
        assertEquals(0, count(R.string.completed))

        model.select(Tab.Files)
        // Only that row, so the lazy list composes it whatever the height.
        model.search("VID")
        assertTrue(count(R.string.demo_not_sent) > 0)
        model.openFile(model.state.entries.last().id)
        assertTrue(count(R.string.demo_not_sent) > 0)
    }

    @Test
    fun theUploadNotificationSaysItIsADemo() {
        val before = UploadHost.executor
        UploadHost.executor = executor
        UploadHost.io = Dispatchers.Main
        try {
            executor.add("a.mp4", 100)
            val app = rule.activity.applicationContext
            val service = Robolectric.buildService(UploadService::class.java).create().get()
            rule.runOnUiThread {
                service.onStartCommand(Intent(app, UploadService::class.java).setAction(PAUSE), 0, 1)
            }
            shadowOf(Looper.getMainLooper()).idle()
            val shown = shadowOf(app.getSystemService(NotificationManager::class.java)).getNotification(1)!!
            assertEquals(text(R.string.demo_nothing_sent), shown.extras.getCharSequence(Notification.EXTRA_SUB_TEXT)?.toString())
        } finally {
            UploadHost.executor = before
            UploadHost.io = Dispatchers.IO
        }
    }

    @Test
    fun theDemoSwitchesAreOnlyInADebuggableBuild() {
        val info = rule.activity.applicationInfo
        val flags = info.flags
        info.flags = flags and ApplicationInfo.FLAG_DEBUGGABLE.inv()
        try {
            val model = model()
            signIn(model)
            model.select(Tab.Settings)
            app(model)
            assertEquals(0, count(R.string.demo_offline))
            assertEquals(0, count(R.string.demo_lose_access))
            rule.onNodeWithText(text(R.string.sign_out)).assertExists()
        } finally {
            info.flags = flags
        }
    }
}
