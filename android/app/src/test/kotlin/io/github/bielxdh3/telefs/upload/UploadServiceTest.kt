package io.github.bielxdh3.telefs.upload

import android.app.ForegroundServiceStartNotAllowedException
import android.app.Notification
import android.app.NotificationManager
import android.app.Service
import android.content.ComponentName
import android.content.Context
import android.content.ContextWrapper
import android.content.Intent
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import android.content.pm.ServiceInfo
import android.os.Looper
import io.github.bielxdh3.telefs.MainActivity
import java.time.Duration
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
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
import uniffi.telefs_android_bridge.UploadState

private const val PROGRESS = 1
private const val STOPPED = 2

/** The service on the JVM, with the queue on the main looper so that each second is stepped by hand. */
@RunWith(RobolectricTestRunner::class)
// SDK 35: Robolectric needs Java 21 for 36, and the build runs on 17.
@Config(sdk = [35])
class UploadServiceTest {
    private val app get() = RuntimeEnvironment.getApplication()
    private val manager get() = app.getSystemService(NotificationManager::class.java)
    private val executor = FakeUploadExecutor(step = 10) { delay(it) }
    private lateinit var previous: UploadExecutor

    /** Robolectric's own network counts as mobile data, which uploads wait out by default. */
    private fun onWifi() {
        val connectivity = app.getSystemService(ConnectivityManager::class.java)
        val capabilities = ShadowNetworkCapabilities.newInstance()
        shadowOf(capabilities).addCapability(NetworkCapabilities.NET_CAPABILITY_NOT_METERED)
        shadowOf(connectivity).setNetworkCapabilities(connectivity.activeNetwork, capabilities)
    }

    @Before
    fun replaceTheHost() {
        previous = UploadHost.executor
        UploadHost.executor = executor
        UploadHost.offline = false
        UploadHost.io = Dispatchers.Main
        onWifi()
    }

    @After
    fun restoreTheHost() {
        UploadHost.executor = previous
        UploadHost.offline = false
        UploadHost.io = Dispatchers.IO
    }

    private fun language(tag: String) =
        app.getSharedPreferences(MainActivity.PREFS, Context.MODE_PRIVATE).edit()
            .putString(MainActivity.LANGUAGE, tag).commit()

    private fun create() = Robolectric.buildService(UploadService::class.java).create()

    private fun idle(seconds: Long = 0) = shadowOf(Looper.getMainLooper()).idleFor(Duration.ofSeconds(seconds))

    private fun UploadService.command(startId: Int = 1, action: String? = null): Int {
        val result = onStartCommand(Intent(app, UploadService::class.java).setAction(action), 0, startId)
        idle()
        return result
    }

    private fun notification(id: Int): Notification? = shadowOf(manager).getNotification(id)

    private val Notification.title get() = extras.getCharSequence(Notification.EXTRA_TITLE).toString()
    private val Notification.text get() = extras.getCharSequence(Notification.EXTRA_TEXT)?.toString()
    private val Notification.ongoing get() = flags and Notification.FLAG_ONGOING_EVENT != 0
    private val Notification.buttons get() = actions.orEmpty().map { it.title.toString() }
    private val Notification.buttonAction get() = shadowOf(actions.single().actionIntent).savedIntent.action

    /** The service gave up the foreground and stopped, leaving an ordinary notification behind. */
    private fun assertLeftBehind(service: UploadService, startId: Int, title: String, button: String, action: String) {
        val shadow = shadowOf(service)
        assertTrue(shadow.isForegroundStopped)
        assertFalse(shadow.notificationShouldRemoved)
        assertTrue(shadow.isStoppedBySelf)
        assertEquals(startId, shadow.stopSelfId)
        val left = notification(PROGRESS)!!
        assertEquals(title, left.title)
        assertEquals(listOf(button), left.buttons)
        assertEquals(action, left.buttonAction)
        assertFalse(left.ongoing)
    }

    @Test
    fun aStartGoesToTheForegroundAsADataSyncAndShowsTheProgress() {
        executor.add("a.mp4", 100)
        val service = create().get()

        assertEquals(Service.START_NOT_STICKY, service.command())
        idle(3)

        assertEquals(ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC, service.foregroundServiceType)
        assertEquals(PROGRESS, shadowOf(service).lastForegroundNotificationId)
        val shown = notification(PROGRESS)!!
        assertEquals("a.mp4", shown.title)
        assertTrue(shown.text!!.startsWith("Uploading · "))
        assertTrue(shown.extras.getInt(Notification.EXTRA_PROGRESS) > 0)
        assertEquals(listOf("Pause"), shown.buttons)
        assertEquals(PAUSE, shown.buttonAction)
        assertTrue(shown.ongoing)
        assertFalse(shadowOf(service).isStoppedBySelf)
    }

    @Test
    fun theNotificationCountsThePartsOfTheFileBeingSent() {
        executor.add("a.mp4", 80L * 1024 * 1024)
        val service = create().get()

        service.command()

        val shown = notification(PROGRESS)!!
        assertEquals("a.mp4", shown.title)
        assertEquals("Uploading · 0% · 0 of 3 parts", shown.text)
        assertEquals(listOf("Pause"), shown.buttons)
    }

    // The notification shows on the lock screen, and a detached one is not rewritten later.
    @Test
    fun noFileNameIsShownWhileTheAppLockIsOnOrOnceTheSendingStopped() {
        app.getSharedPreferences(MainActivity.PREFS, Context.MODE_PRIVATE).edit()
            .putBoolean(MainActivity.APP_LOCK, true).commit()
        executor.add("secret.mp4", 100)
        val service = create().get()
        service.command()

        val locked = notification(PROGRESS)!!
        assertEquals("Uploading", locked.title)
        assertEquals("0% · 0 of 1 part", locked.text)

        app.getSharedPreferences(MainActivity.PREFS, Context.MODE_PRIVATE).edit()
            .putBoolean(MainActivity.APP_LOCK, false).commit()
        service.command(2, PAUSE)
        idle(2)

        assertEquals("Uploads paused", notification(PROGRESS)!!.title)
        assertFalse(notification(PROGRESS)!!.text!!.contains("secret"))
    }

    @Test
    fun thePauseButtonPausesAndTheResumeButtonSendsAgain() {
        executor.add("a.mp4", 100)
        val service = create().get()
        service.command()

        service.command(2, PAUSE)
        idle(2)

        assertEquals(UploadState.PAUSED, executor.uploads().single().state)
        assertLeftBehind(service, 2, "Uploads paused", "Resume", RESUME)

        val again = create().get()
        again.command(3, RESUME)
        idle(2)

        assertEquals("a.mp4", notification(PROGRESS)!!.title)
        assertTrue(executor.uploads().single().bytesSent > 0uL)
    }

    @Test
    fun aFailedUploadLeavesATryAgainButton() {
        executor.fail(executor.add("a.mp4", 100).toULong())
        val service = create().get()

        service.command()

        assertLeftBehind(service, 1, "Uploads failed", "Try again", RETRY)
    }

    @Test
    fun whileOfflineItLeavesAWaitingNotification() {
        executor.add("a.mp4", 100)
        UploadHost.offline = true
        val service = create().get()

        service.command()

        assertLeftBehind(service, 1, "Uploads waiting", "Try again", RETRY)
    }

    @Test
    fun aSentQueueRemovesTheNotificationAndStops() {
        executor.add("a.mp4", 10)
        val service = create().get()

        service.command()
        idle(3)

        assertTrue(shadowOf(service).notificationShouldRemoved)
        assertTrue(shadowOf(service).isStoppedBySelf)
        assertNull(notification(PROGRESS))
        assertNull(notification(STOPPED))
    }

    @Test
    fun anErrorStopsAndSaysToOpenTheApp() {
        executor.add("a.mp4", 100)
        UploadHost.executor = object : UploadExecutor by executor {
            override suspend fun runUploads(maySend: () -> Boolean): Boolean = error("broken")
        }
        val service = create().get()

        service.command()
        idle(1)

        assertTrue(shadowOf(service).notificationShouldRemoved)
        assertTrue(shadowOf(service).isStoppedBySelf)
        assertEquals("Open TeleFS to continue uploading", notification(STOPPED)!!.title)
    }

    @Test
    fun whenTheDaysTimeIsUpItStopsAndWarnsAboutWhatIsOnlyInMemory() {
        language("pt")
        executor.add("a.mp4", 100)
        UploadHost.executor = object : UploadExecutor by executor {
            override fun ramOnlyUploads() = 1L
        }
        val service = create().get()
        service.command()

        service.onTimeout(1, ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC)
        idle(1)

        assertTrue(shadowOf(service).notificationShouldRemoved)
        assertTrue(shadowOf(service).isStoppedBySelf)
        assertEquals(UploadState.QUEUED, executor.uploads().single().state)
        val stopped = notification(STOPPED)!!
        assertEquals("Abra o TeleFS para continuar o envio", stopped.title)
        assertTrue(stopped.text!!.startsWith("Há alterações só na memória"))
    }

    @Test
    fun aRefusedForegroundStartSendsNothingAndTheNextOneClearsItsNotice() {
        executor.add("a.mp4", 100)
        val refused = create().get()
        shadowOf(refused).setThrowInStartForeground(ForegroundServiceStartNotAllowedException("time is up"))

        assertEquals(Service.START_NOT_STICKY, refused.command(7))
        idle(2)

        assertEquals(7, shadowOf(refused).stopSelfId)
        assertEquals("Open TeleFS to continue uploading", notification(STOPPED)!!.title)
        assertNull(notification(PROGRESS))
        assertEquals(0uL, executor.uploads().single().bytesSent)

        create().get().command()

        assertNull(notification(STOPPED))
    }

    @Test
    fun theStoppedNotificationOfTheDemoSaysThatNothingWasSent() {
        executor.add("a.mp4", 100)
        val refused = create().get()
        shadowOf(refused).setThrowInStartForeground(ForegroundServiceStartNotAllowedException("time is up"))

        refused.command()

        val stopped = notification(STOPPED)!!
        assertEquals("Demo: nothing was sent", stopped.extras.getCharSequence(Notification.EXTRA_SUB_TEXT)?.toString())
    }

    @Test
    fun aLockScreenThatHidesContentGetsAVersionWithoutTheFileName() {
        executor.add("a.mp4", 100)
        val service = create().get()

        service.command()

        val shown = notification(PROGRESS)!!
        assertEquals(Notification.VISIBILITY_PRIVATE, shown.visibility)
        val public = shown.publicVersion!!
        assertEquals("Uploading", public.title)
        assertEquals("0% · 0 of 1 part", public.text)
        assertEquals("Demo: nothing was sent", public.extras.getCharSequence(Notification.EXTRA_SUB_TEXT)?.toString())
        assertEquals(listOf("Pause"), public.buttons)
    }

    @Test
    fun aDestroyedServiceSendsNoMore() {
        executor.add("a.mp4", 100)
        val controller = create()
        controller.get().command()
        idle(1)

        controller.destroy()
        idle()
        val sent = executor.uploads().single().bytesSent
        idle(5)

        assertEquals(sent, executor.uploads().single().bytesSent)
    }

    @Test
    fun theChannelAndTheNotificationFollowTheLanguagePickedInTheApp() {
        language("pt")
        executor.add("a.mp4", 100)
        val service = create().get()

        service.command()

        fun channel() = manager.getNotificationChannel("uploads")
        assertEquals("Envios", channel().name.toString())
        assertEquals(NotificationManager.IMPORTANCE_LOW, channel().importance)
        val shown = notification(PROGRESS)!!
        assertEquals("a.mp4", shown.title)
        assertEquals("Enviando · 0% · 0 de 1 parte", shown.text)
        assertEquals(listOf("Pausar"), shown.buttons)

        language("en")
        service.command(2)

        assertEquals("Uploads", channel().name.toString())
    }

    // The process died and took the queue: a button of the notification it left has nothing to act on.
    @Test
    fun aButtonWhoseQueueIsGoneSaysToOpenTheAppInsteadOfDone() {
        val service = create().get()

        service.command(1, RESUME)
        idle(2)

        assertNull(notification(PROGRESS))
        assertTrue(shadowOf(service).isStoppedBySelf)
        val stopped = notification(STOPPED)!!
        assertEquals("Open TeleFS to continue uploading", stopped.title)
        assertNull(stopped.extras.getCharSequence(Notification.EXTRA_SUB_TEXT))
    }

    @Test
    fun startAsksForTheForegroundServiceAndSaysWhetherAndroidAccepted() {
        assertTrue(UploadService.start(app))
        assertEquals(ComponentName(app, UploadService::class.java), shadowOf(app).nextStartedService.component)

        val refusing = object : ContextWrapper(app) {
            override fun startForegroundService(service: Intent): ComponentName =
                throw ForegroundServiceStartNotAllowedException("in the background")
        }
        assertFalse(UploadService.start(refusing))
    }
}
