package io.github.bielxdh3.telefs.upload

import android.app.KeyguardManager
import android.app.Notification
import android.app.NotificationManager
import android.content.Context
import android.content.Intent
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import android.os.BatteryManager
import android.os.Looper
import io.github.bielxdh3.telefs.MainActivity
import java.time.Duration
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.shadows.ShadowNetworkCapabilities

/** Network, battery and lock screen rules of the upload service. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class PhoneRulesTest {
    private val app get() = RuntimeEnvironment.getApplication()
    private val manager get() = app.getSystemService(NotificationManager::class.java)
    private val prefs get() = app.getSharedPreferences(MainActivity.PREFS, Context.MODE_PRIVATE)
    private val executor = FakeUploadExecutor(step = 10) { delay(it) }
    private lateinit var previous: UploadExecutor

    @Before
    fun replaceTheHost() {
        previous = UploadHost.executor
        UploadHost.executor = executor
        UploadHost.io = Dispatchers.Main
        // Left on by whichever test simulated no connection last.
        UploadHost.offline = false
        network(metered = false)
        executor.add("a.mp4", 10_000)
    }

    @After
    fun restoreTheHost() {
        UploadHost.executor = previous
        UploadHost.io = Dispatchers.IO
    }

    private fun idle(seconds: Long) = shadowOf(Looper.getMainLooper()).idleFor(Duration.ofSeconds(seconds))

    private fun start(): UploadService {
        val service = Robolectric.buildService(UploadService::class.java).create().get()
        service.onStartCommand(Intent(app, UploadService::class.java), 0, 1)
        idle(5)
        return service
    }

    private fun network(metered: Boolean) {
        val connectivity = app.getSystemService(ConnectivityManager::class.java)
        val capabilities = ShadowNetworkCapabilities.newInstance()
        if (!metered) shadowOf(capabilities).addCapability(NetworkCapabilities.NET_CAPABILITY_NOT_METERED)
        shadowOf(connectivity).setNetworkCapabilities(connectivity.activeNetwork, capabilities)
    }

    @Suppress("DEPRECATION")
    private fun battery(level: Int, charging: Boolean) {
        // Robolectric keeps the first sticky broadcast of an action until it is removed.
        app.removeStickyBroadcast(Intent(Intent.ACTION_BATTERY_CHANGED))
        app.sendStickyBroadcast(
        Intent(Intent.ACTION_BATTERY_CHANGED)
            .putExtra(BatteryManager.EXTRA_LEVEL, level)
            .putExtra(BatteryManager.EXTRA_SCALE, 100)
            .putExtra(BatteryManager.EXTRA_PLUGGED, if (charging) BatteryManager.BATTERY_PLUGGED_AC else 0),
        )
    }

    private val sent get() = executor.uploads().single().bytesSent

    private fun title(id: Int = 1) =
        shadowOf(manager).getNotification(id)?.extras?.getCharSequence(Notification.EXTRA_TITLE)?.toString()

    @Test
    fun onMobileDataItWaitsAndGoesOnByItselfOnWifi() {
        network(metered = true)
        val service = start()

        assertEquals(0uL, sent)
        assertEquals("Uploads waiting", title())
        assertFalse(shadowOf(service).isStoppedBySelf)

        network(metered = false)
        idle(130)

        assertTrue(sent > 0uL)
    }

    @Test
    fun mobileDataCanBeAllowed() {
        network(metered = true)
        prefs.edit().putBoolean("mobile_data", true).commit()

        start()

        assertTrue(sent > 0uL)
    }

    @Test
    fun atOnePerCentItPausesUntilTheChargerIsIn() {
        battery(1, charging = false)
        val service = start()

        assertEquals(0uL, sent)
        assertFalse(shadowOf(service).isStoppedBySelf)

        battery(1, charging = true)
        idle(130)

        assertTrue(sent > 0uL)
    }

    @Test
    fun atFivePerCentItWarnsAndGoesOn() {
        battery(15, charging = false)
        start()
        assertNull(title(3))

        battery(5, charging = false)
        idle(3)

        assertNotNull(title(3))
        assertTrue(sent > 0uL)
    }

    @Test
    fun aLockedPhoneShowsTheProgressWithoutTheFileName() {
        shadowOf(app.getSystemService(KeyguardManager::class.java)).setKeyguardLocked(true)

        start()

        assertEquals("Uploading", title())
        assertTrue(shadowOf(manager).getNotification(1).extras.getInt(Notification.EXTRA_PROGRESS_MAX) > 0)
    }

    @Test
    fun theFileNameOnTheLockScreenCanBeAllowed() {
        shadowOf(app.getSystemService(KeyguardManager::class.java)).setKeyguardLocked(true)
        prefs.edit().putBoolean("hide_name", false).commit()

        start()

        assertEquals("a.mp4", title())
    }

    @Test
    fun cancellingTheLastUploadWhileHeldStopsTheService() {
        network(metered = true)
        val service = start()

        executor.cancel(executor.uploads().single())
        service.onStartCommand(Intent(app, UploadService::class.java), 0, 2)
        idle(5)

        assertTrue(shadowOf(service).isStoppedBySelf)
    }
}
