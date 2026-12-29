package io.github.bielxdh3.telefs

import android.Manifest
import android.app.Activity
import android.app.KeyguardManager
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.ConnectivityManager
import android.net.Uri
import android.os.Looper
import android.provider.DocumentsContract
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isToggleable
import androidx.compose.ui.test.junit4.createEmptyComposeRule
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.lifecycle.ViewModelProvider
import io.github.bielxdh3.telefs.upload.FakeUploadExecutor
import io.github.bielxdh3.telefs.upload.UploadExecutor
import io.github.bielxdh3.telefs.upload.UploadHost
import io.github.bielxdh3.telefs.upload.UploadService
import java.io.File
import java.time.Duration
import kotlinx.coroutines.Dispatchers
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.shadows.ShadowSystemClock

/** What the activity does with the queue and the service. */
@RunWith(RobolectricTestRunner::class)
// SDK 35: Robolectric needs Java 21 for 36, and the build runs on 17.
@Config(sdk = [35], qualifiers = "w360dp-h640dp")
class MainActivityTest {
    @get:Rule
    val rule = createEmptyComposeRule()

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

    /** A new upload as the user makes one: signed in, the upload button, the system picker. */
    private fun MainActivity.addUpload() {
        Robolectric.buildContentProvider(PickedProvider::class.java).create("picked")
        val model = ViewModelProvider(this)[AppViewModel::class.java].model
        model.qrScanned()
        model.openDrive(model.state.drives.first().id)
        model.select(Tab.Files)
        rule.onNode(hasText(getString(R.string.upload))).performClick()
        rule.waitForIdle()
        val request = shadowOf(this).nextStartedActivityForResult
        assertEquals(Intent.ACTION_OPEN_DOCUMENT, request.intent.action)
        shadowOf(this).receiveResult(request.intent, Activity.RESULT_OK, Intent().setData(Uri.parse("content://picked/1")))
        rule.waitForIdle()
        idle()
        assertEquals(listOf("Viagem.mp4"), executor.uploads().map { it.name })
    }

    // A queue held for Wi-Fi sleeps up to a minute: the switch has to wake it.
    @Test
    fun allowingMobileDataWakesTheWaitingUploadsAtOnce() {
        val activity = open()
        activity.addUpload()
        while (startedService() != null) Unit

        val model = ViewModelProvider(activity)[AppViewModel::class.java].model
        model.select(Tab.Settings)
        rule.onNode(isToggleable() and hasText(activity.getString(R.string.mobile_data))).performScrollTo().performClick()
        rule.waitForIdle()
        idle()

        assertEquals(service, startedService())
    }

    // The system keeps the list of drives until told: the lock can hide or show them.
    @Test
    fun turningTheAppLockTellsTheSystemTheDrivesChanged() {
        val activity = open()
        val lock = ViewModelProvider(activity)[AppViewModel::class.java].lock(activity)
        val roots = DocumentsContract.buildRootsUri("${app.packageName}.documents")
        fun told() = shadowOf(app.contentResolver).notifiedUris.count { it.uri == roots }
        val before = told()

        lock.set(true)
        assertEquals(before + 1, told())
        lock.set(false)
        assertEquals(before + 2, told())
    }

    @Test
    fun theAppGoesOfflineWithTheNetworkAndComesBackWithIt() {
        val activity = open()
        val model = ViewModelProvider(activity)[AppViewModel::class.java].model
        val connectivity = app.getSystemService(ConnectivityManager::class.java)
        val watching = shadowOf(connectivity).networkCallbacks
        val network = connectivity.activeNetwork!!

        watching.forEach { it.onLost(network) }
        idle()
        assertEquals(true, model.state.offline)

        watching.forEach { it.onAvailable(network) }
        idle()
        assertFalse(model.state.offline)
    }

    // Nobody watches the network once the screen is gone: what was lost then must not hold the queue.
    @Test
    fun aNetworkLostBeforeLeavingDoesNotHoldTheUploads() {
        val controller = Robolectric.buildActivity(MainActivity::class.java).setup()
        idle()
        val connectivity = app.getSystemService(ConnectivityManager::class.java)
        val network = connectivity.activeNetwork!!
        shadowOf(connectivity).networkCallbacks.forEach { it.onLost(network) }
        idle()

        controller.pause().stop()

        assertEquals(true, UploadHost.policy.maySend())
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

    // The share sheet names the file: a copy that is ready after the app locked must not open it.
    @Test
    fun aCopyReadyWhileLockedIsNotShared() {
        shadowOf(app.getSystemService(KeyguardManager::class.java)).setIsDeviceSecure(true)
        val activity = open()
        val lock = ViewModelProvider(activity)[AppViewModel::class.java].lock(activity)
        lock.set(true)
        lock.stopped()
        ShadowSystemClock.advanceBy(Duration.ofMillis(LOCK_AFTER_MS))
        lock.started()
        val copy = File(app.cacheDir, "shared/one/secret.txt")
        copy.parentFile!!.mkdirs()
        copy.writeText("x")

        // No idle before this: the lock screen's system prompt has no Robolectric stand-in.
        ViewModelProvider(activity)[AppViewModel::class.java].model.onShareReady(copy)

        assertNull(shadowOf(activity).nextStartedActivity)
        assertFalse(copy.exists())
    }

    @Test
    fun theActivityIsInTheLanguagePickedInTheApp() {
        app.getSharedPreferences(MainActivity.PREFS, Context.MODE_PRIVATE).edit()
            .putString(MainActivity.LANGUAGE, "pt").commit()

        assertEquals("Envios", open().getString(R.string.upload_channel))
    }
}
