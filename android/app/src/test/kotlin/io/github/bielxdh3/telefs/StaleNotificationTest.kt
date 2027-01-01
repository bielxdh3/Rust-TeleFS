package io.github.bielxdh3.telefs

import android.app.Notification
import android.app.NotificationManager
import android.os.Looper
import androidx.compose.ui.test.junit4.createEmptyComposeRule
import io.github.bielxdh3.telefs.upload.FakeUploadExecutor
import io.github.bielxdh3.telefs.upload.UploadHost
import org.junit.After
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

/** "Uploads paused" outlived the process that held the queue. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class StaleNotificationTest {
    @get:Rule
    val rule = createEmptyComposeRule()

    private val before = UploadHost.executor

    @Before
    fun emptyQueue() {
        UploadHost.executor = FakeUploadExecutor { }
    }

    @After
    fun putBack() {
        UploadHost.executor = before
    }

    @Test
    fun openingTheAppWithAnEmptyQueueRemovesTheOldNotification() {
        val context = RuntimeEnvironment.getApplication()
        val manager = context.getSystemService(NotificationManager::class.java)
        // The progress notification's id, left behind by a paused queue.
        manager.notify(1, Notification.Builder(context, "uploads").setSmallIcon(R.drawable.ic_upload_notification).build())

        Robolectric.buildActivity(MainActivity::class.java).setup()

        rule.waitUntil(5_000) {
            shadowOf(Looper.getMainLooper()).idle()
            manager.activeNotifications.none { it.id == 1 }
        }
    }

    /** Posted beside the uploads, it is an ordinary one: it stays when the process is killed. */
    @Test
    fun openingTheAppRemovesAJobsNotificationLeftByAProcessThatDied() {
        LiveJobs.jobs.clear()
        val context = RuntimeEnvironment.getApplication()
        val manager = context.getSystemService(NotificationManager::class.java)
        manager.notify(4, Notification.Builder(context, "zip").setSmallIcon(R.drawable.ic_upload_notification).build())

        Robolectric.buildActivity(MainActivity::class.java).setup()

        rule.waitUntil(5_000) {
            shadowOf(Looper.getMainLooper()).idle()
            manager.activeNotifications.none { it.id == 4 }
        }
    }
}
