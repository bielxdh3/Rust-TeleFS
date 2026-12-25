package io.github.bielxdh3.telefs

import android.Manifest
import android.content.ComponentName
import android.content.Context
import android.content.pm.PackageManager
import android.os.Looper
import androidx.lifecycle.ViewModelProvider
import io.github.bielxdh3.telefs.upload.FakeUploadExecutor
import io.github.bielxdh3.telefs.upload.UploadExecutor
import io.github.bielxdh3.telefs.upload.UploadHost
import io.github.bielxdh3.telefs.upload.UploadService
import kotlinx.coroutines.Dispatchers
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

/** What the activity does with the queue and the service. */
@RunWith(RobolectricTestRunner::class)
// SDK 35: Robolectric needs Java 21 for 36, and the build runs on 17.
@Config(sdk = [35])
class MainActivityTest {
    private val app get() = RuntimeEnvironment.getApplication()
    private val executor = FakeUploadExecutor { }
    private lateinit var previous: UploadExecutor

    @Before
    fun replaceTheHost() {
        previous = UploadHost.executor
        UploadHost.executor = executor
        UploadHost.io = Dispatchers.Main
    }

    @After
    fun restoreTheHost() {
        UploadHost.executor = previous
        UploadHost.io = Dispatchers.IO
    }

    private fun idle() = shadowOf(Looper.getMainLooper()).idle()

    private fun open(): MainActivity {
        val activity = Robolectric.buildActivity(MainActivity::class.java).setup().get()
        idle()
        return activity
    }

    private fun startedService(): ComponentName? = shadowOf(app).nextStartedService?.component

    private val service get() = ComponentName(app, UploadService::class.java)

    private fun MainActivity.addUpload() {
        val model = ViewModelProvider(this)[AppViewModel::class.java].model
        // Files are only queued into an open drive.
        model.qrScanned()
        model.openDrive(model.state.drives.first().id)
        model.addUpload()
        idle()
    }

    @Test
    fun comingToTheForegroundStartsTheServiceForWhatIsQueued() {
        executor.add("a.mp4", 100)

        val activity = open()

        assertEquals(service, startedService())
        assertNull(shadowOf(activity).lastRequestedPermission)
    }

    @Test
    fun comingToTheForegroundWithNothingQueuedStartsNothing() {
        open()

        assertNull(startedService())
    }

    @Test
    fun aNewUploadAsksForNotificationsAndARefusalStillStartsTheService() {
        val activity = open()

        activity.addUpload()

        val asked = shadowOf(activity).lastRequestedPermission
        assertEquals(listOf(Manifest.permission.POST_NOTIFICATIONS), asked.requestedPermissions.toList())
        assertNull(startedService())

        activity.onRequestPermissionsResult(
            asked.requestCode,
            arrayOf(Manifest.permission.POST_NOTIFICATIONS),
            intArrayOf(PackageManager.PERMISSION_DENIED),
        )

        assertEquals(service, startedService())
    }

    @Test
    fun aNewUploadWithNotificationsAllowedStartsTheServiceAtOnce() {
        shadowOf(app).grantPermissions(Manifest.permission.POST_NOTIFICATIONS)
        val activity = open()

        activity.addUpload()

        assertNull(shadowOf(activity).lastRequestedPermission)
        assertEquals(service, startedService())
    }

    @Test
    fun theActivityIsInTheLanguagePickedInTheApp() {
        app.getSharedPreferences(MainActivity.PREFS, Context.MODE_PRIVATE).edit()
            .putString(MainActivity.LANGUAGE, "pt").commit()

        assertEquals("Envios", open().getString(R.string.upload_channel))
    }
}
