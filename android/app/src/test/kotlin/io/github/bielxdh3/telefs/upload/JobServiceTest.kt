package io.github.bielxdh3.telefs.upload

import android.app.ForegroundServiceStartNotAllowedException
import android.app.Notification
import android.app.NotificationManager
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import android.os.Looper
import io.github.bielxdh3.telefs.EndedJob
import io.github.bielxdh3.telefs.JobEnd
import io.github.bielxdh3.telefs.JobKind
import io.github.bielxdh3.telefs.LiveJobs
import io.github.bielxdh3.telefs.MainActivity
import io.github.bielxdh3.telefs.PhoneJobs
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
import uniffi.telefs_android_bridge.UploadState

private const val PROGRESS = 1
private const val STOPPED = 2
private const val JOB = 4
private const val JOB_STOPPED = 5

/** The upload service holding a ZIP job, alone and next to uploads. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class JobServiceTest {
    private val app get() = RuntimeEnvironment.getApplication()
    private val manager get() = app.getSystemService(NotificationManager::class.java)
    private val executor = FakeUploadExecutor(step = 10) { delay(it) }
    private val watch by lazy { PhoneJobs(app) { true } }
    private lateinit var previous: UploadExecutor
    private var percent = 40
    private var cancelled = 0

    @Before
    fun replaceTheHost() {
        previous = UploadHost.executor
        UploadHost.executor = executor
        UploadHost.offline = false
        UploadHost.io = Dispatchers.Main
        LiveJobs.jobs.clear()
        val connectivity = app.getSystemService(ConnectivityManager::class.java)
        val capabilities = ShadowNetworkCapabilities.newInstance()
        shadowOf(capabilities).addCapability(NetworkCapabilities.NET_CAPABILITY_NOT_METERED)
        shadowOf(connectivity).setNetworkCapabilities(connectivity.activeNetwork, capabilities)
    }

    @After
    fun restoreTheHost() {
        UploadHost.executor = previous
        UploadHost.io = Dispatchers.IO
        LiveJobs.jobs.clear()
        LiveJobs.changed = {}
    }

    private fun idle(seconds: Long = 0) = shadowOf(Looper.getMainLooper()).idleFor(Duration.ofSeconds(seconds))

    private fun create() = Robolectric.buildService(UploadService::class.java).create().get()

    private fun UploadService.command(startId: Int, action: String? = null, job: String? = null) {
        onStartCommand(Intent(app, UploadService::class.java).setAction(action).putExtra("job", job), 0, startId)
        idle()
    }

    private fun begin(name: String = "Trip.zip") =
        watch.begin(JobKind.Make, { name }, { percent }) { cancelled++ }!!

    private fun notification(id: Int): Notification? = shadowOf(manager).getNotification(id)

    private val Notification.title get() = extras.getCharSequence(Notification.EXTRA_TITLE).toString()
    private val Notification.text get() = extras.getCharSequence(Notification.EXTRA_TEXT)?.toString()
    private val Notification.buttons get() = actions.orEmpty().map { it.title.toString() }

    @Test
    fun aJobAloneGoesToTheForegroundWithItsProgressAndStopsWhenItEnds() {
        val ticket = begin()
        val service = create()

        service.command(1, "job")

        assertEquals(ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC, service.foregroundServiceType)
        assertEquals(JOB, shadowOf(service).lastForegroundNotificationId)
        assertEquals("Trip.zip", notification(JOB)!!.title)
        assertEquals("Making a ZIP · 40%", notification(JOB)!!.text)
        assertEquals(listOf("Cancel"), notification(JOB)!!.buttons)
        assertNull(notification(PROGRESS))

        percent = 70
        idle(2)
        assertEquals("Making a ZIP · 70%", notification(JOB)!!.text)

        ticket.end()
        idle()
        assertTrue(shadowOf(service).isStoppedBySelf)
        assertTrue(shadowOf(service).isForegroundStopped)
        assertNull(notification(JOB))
    }

    @Test
    fun theNameIsHiddenAsTheSettingSays() {
        app.getSharedPreferences(MainActivity.PREFS, Context.MODE_PRIVATE).edit()
            .putBoolean(MainActivity.APP_LOCK, true).commit()
        begin("secret.zip")
        val service = create()

        service.command(1, "job")

        assertEquals("Making a ZIP", notification(JOB)!!.title)
        assertEquals("40%", notification(JOB)!!.text)
    }

    @Test
    fun aLockScreenThatHidesContentGetsNoName() {
        begin()
        val service = create()

        service.command(1, "job")

        val shown = notification(JOB)!!
        assertEquals(Notification.VISIBILITY_PRIVATE, shown.visibility)
        assertEquals("Making a ZIP", shown.publicVersion!!.title)
    }

    @Test
    fun cancelOnTheNotificationReachesTheJobAndATapOpensIt() {
        begin()
        val service = create()
        service.command(1, "job")
        val shown = notification(JOB)!!

        val button = shadowOf(shown.actions.single().actionIntent).savedIntent
        service.command(2, button.action, button.getStringExtra("job"))

        assertEquals(1, cancelled)
        assertEquals("Make", shadowOf(shown.contentIntent).savedIntent.getStringExtra("zip_job"))
    }

    @Test
    fun uploadsThatEndDoNotStopAJob() {
        executor.add("a.mp4", 10)
        begin()
        val service = create()

        service.command(1, "job")
        service.command(2)
        idle(4)

        assertEquals(UploadState.CONFIRMED, executor.uploads().single().state)
        assertFalse(shadowOf(service).isStoppedBySelf)
        assertEquals(JOB, shadowOf(service).lastForegroundNotificationId)
        assertNotNull(notification(JOB))
        assertNull(notification(PROGRESS))
    }

    @Test
    fun aJobThatEndsDoesNotStopTheUploads() {
        executor.add("a.mp4", 100)
        val ticket = begin()
        val service = create()
        service.command(1)
        service.command(2, "job")

        ticket.end()
        idle(2)

        assertFalse(shadowOf(service).isStoppedBySelf)
        assertEquals("a.mp4", notification(PROGRESS)!!.title)
        assertNull(notification(JOB))
    }

    @Test
    fun pausingTheUploadsDoesNotPauseTheJob() {
        executor.add("a.mp4", 100)
        begin()
        val service = create()
        service.command(1)
        service.command(2, "job")

        service.command(3, PAUSE)
        idle(2)

        assertEquals(0, cancelled)
        assertFalse(shadowOf(service).isStoppedBySelf)
        assertEquals("Uploads paused", notification(PROGRESS)!!.title)
        assertEquals("Trip.zip", notification(JOB)!!.title)
    }

    @Test
    fun whenTheDaysTimeIsUpTheJobIsCancelledAndSaysSo() {
        val ticket = begin()
        val service = create()
        service.command(1, "job")

        service.onTimeout(1, ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC)
        idle()
        ticket.end()
        idle(2)

        assertEquals(1, cancelled)
        assertTrue(shadowOf(service).isStoppedBySelf)
        assertNull(notification(JOB))
        // No upload was going on, so none is said to have stopped.
        assertNull(notification(STOPPED))
        assertEquals("ZIP not finished", notification(JOB_STOPPED)!!.title)
        assertEquals(listOf(JobEnd.TimeUp), watch.ended().map(EndedJob::how))
    }

    @Test
    fun aRefusedForegroundStartCancelsTheJob() {
        begin()
        val service = create()
        shadowOf(service).setThrowInStartForeground(ForegroundServiceStartNotAllowedException("no"))

        service.command(1, "job")

        assertEquals(1, cancelled)
        assertEquals("ZIP not finished", notification(JOB_STOPPED)!!.title)
        assertEquals(listOf(JobEnd.NotAllowed), watch.ended().map(EndedJob::how))
    }

    @Test
    fun aRefusedStartStopsEveryJobWithoutAskingForTheForegroundAgain() {
        begin()
        begin("b.zip")
        val service = create()
        shadowOf(service).setThrowInStartForeground(ForegroundServiceStartNotAllowedException("no"))

        service.command(1, "job")

        assertEquals(2, cancelled)
        assertNull(notification(JOB))
        assertEquals(listOf(JobEnd.NotAllowed, JobEnd.NotAllowed), watch.ended().map(EndedJob::how))
    }

    @Test
    fun aJobBegunWhileTheSendingIsStoppingKeepsTheService() {
        executor.add("a.mp4", 100)
        val service = create()
        service.command(1)

        service.onTimeout(1, ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC)
        // The person is back before the sending has stopped, and begins a ZIP.
        begin()
        service.command(2, "job")
        idle(5)

        assertFalse(shadowOf(service).isStoppedBySelf)
        assertEquals(JOB, shadowOf(service).lastForegroundNotificationId)
        assertNotNull(notification(JOB))
        assertNull(notification(PROGRESS))
    }
}
