package io.github.bielxdh3.telefs

import android.content.Intent
import android.net.Uri
import android.os.Looper
import androidx.lifecycle.ViewModelProvider
import io.github.bielxdh3.telefs.upload.FakeUploadExecutor
import io.github.bielxdh3.telefs.upload.UploadExecutor
import io.github.bielxdh3.telefs.upload.UploadHost
import kotlinx.coroutines.Dispatchers
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.Shadows.shadowOf
import org.robolectric.android.controller.ActivityController
import org.robolectric.annotation.Config

/** Files another app shares to TeleFS. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "w360dp-h640dp")
class ShareToAppTest {
    private val app get() = RuntimeEnvironment.getApplication()
    private val executor = FakeUploadExecutor { }
    private lateinit var previous: UploadExecutor

    @Before
    fun replaceTheHost() {
        previous = UploadHost.executor
        UploadHost.executor = executor
        UploadHost.io = Dispatchers.Main
        Robolectric.buildContentProvider(PickedProvider::class.java).create("picked")
    }

    @After
    fun restoreTheHost() {
        UploadHost.executor = previous
        UploadHost.io = Dispatchers.IO
    }

    private fun idle() = shadowOf(Looper.getMainLooper()).idle()

    private fun send(vararg uris: String): Intent {
        val streams = ArrayList(uris.map(Uri::parse))
        val intent = Intent(if (streams.size == 1) Intent.ACTION_SEND else Intent.ACTION_SEND_MULTIPLE)
            .setType("*/*")
            .setClass(app, MainActivity::class.java)
        if (streams.size == 1) intent.putExtra(Intent.EXTRA_STREAM, streams[0])
        else intent.putParcelableArrayListExtra(Intent.EXTRA_STREAM, streams)
        return intent
    }

    private fun start(intent: Intent): ActivityController<MainActivity> {
        val controller = Robolectric.buildActivity(MainActivity::class.java, intent).setup()
        idle()
        return controller
    }

    private fun ActivityController<MainActivity>.signInAndOpenADrive() {
        val model = ViewModelProvider(get())[AppViewModel::class.java].model
        model.qrScanned()
        model.openDrive(model.state.drives.first().id)
        idle()
    }

    private fun queued() = executor.uploads().map { it.name }

    @Test
    fun theSystemOffersTheAppForSharedFiles() {
        for (action in listOf(Intent.ACTION_SEND, Intent.ACTION_SEND_MULTIPLE)) {
            val intent = Intent(action).setType("image/jpeg").addCategory(Intent.CATEGORY_DEFAULT).setPackage(app.packageName)
            val found = app.packageManager.queryIntentActivities(intent, 0).map { it.activityInfo.name }
            assertEquals(action, listOf(ShareActivity::class.java.name), found)
        }
    }

    /** Into the app already open, not a second copy of it in the sender's task. */
    @Test
    fun theShareIsHandedToTheOneMainScreen() {
        val shared = send("content://picked/1").setClass(app, ShareActivity::class.java)
        val forwarder = Robolectric.buildActivity(ShareActivity::class.java, shared).setup().get()

        val next = shadowOf(forwarder).nextStartedActivity
        assertEquals(MainActivity::class.java.name, next.component?.className)
        assertEquals(Intent.ACTION_SEND, next.action)
        val flags = Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP or
            Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_GRANT_READ_URI_PERMISSION
        assertEquals(flags, next.flags and flags)
        assertTrue(forwarder.isFinishing)
    }

    @Test
    fun aSharedFileWaitsForTheDriveAndIsThenQueuedOnce() {
        val activity = start(send("content://picked/1"))
        assertEquals(emptyList<String>(), queued())

        activity.signInAndOpenADrive()
        assertEquals(listOf("Viagem.mp4"), queued())
        val model = ViewModelProvider(activity.get())[AppViewModel::class.java].model
        assertEquals(Tab.Uploads, model.state.tab)

        activity.recreate()
        idle()
        assertEquals(listOf("Viagem.mp4"), queued())
    }

    @Test
    fun severalFilesSharedWhileTheAppIsOpenAreAllQueued() {
        val activity = start(Intent(app, MainActivity::class.java))
        activity.signInAndOpenADrive()

        activity.newIntent(send("content://picked/1", "content://picked/2"))
        idle()

        assertEquals(listOf("Viagem.mp4", "notas_de hoje.txt"), queued())
    }

    /** Another app must not make TeleFS upload what only TeleFS can read. */
    @Test
    fun aPathOrTheAppsOwnContentIsNotTaken() {
        val activity = start(Intent(app, MainActivity::class.java))
        activity.signInAndOpenADrive()

        activity.newIntent(send("file:///data/data/${app.packageName}/no_backup/session"))
        activity.newIntent(send("content://${app.packageName}.share/shared/x"))
        activity.newIntent(send("content://0@${app.packageName}.share/shared/x"))
        idle()

        assertEquals(emptyList<String>(), queued())
    }
}
