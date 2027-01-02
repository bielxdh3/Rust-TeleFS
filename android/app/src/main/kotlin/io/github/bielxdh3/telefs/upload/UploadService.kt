package io.github.bielxdh3.telefs.upload

import android.Manifest
import android.app.Activity
import android.app.KeyguardManager
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder
import io.github.bielxdh3.telefs.MainActivity
import io.github.bielxdh3.telefs.R
import io.github.bielxdh3.telefs.Upload
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay

private const val CHANNEL = "uploads"
private const val PROGRESS_ID = 1
private const val STOPPED_ID = 2
private const val BATTERY_ID = 3

/** What the service works with. The bridge replaces the fake here. */
object UploadHost {
    var executor: UploadExecutor = FakeUploadExecutor { delay(it) }

    /** The offline switch in Settings, which stands in for having no network. */
    @Volatile var offline = false
    var policy = UploadPolicy { !offline }

    /** Where the queue is read and written; a test puts it on the main looper, which it controls. */
    var io: CoroutineDispatcher = Dispatchers.IO
}

/**
 * Android 13 and later: asks to show notifications, without which the service still runs but only
 * the system's task manager shows it. True if a prompt was opened; its answer reaches the activity
 * with [code].
 */
fun Activity.askForUploadNotifications(code: Int): Boolean {
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return false
    if (checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) == PackageManager.PERMISSION_GRANTED) return false
    requestPermissions(arrayOf(Manifest.permission.POST_NOTIFICATIONS), code)
    return true
}

/**
 * Sends the queue in the foreground. Start it with [start], only from a visible activity. It is not
 * restarted by the system: after the process dies, the queue resumes when the user opens the app.
 */
class UploadService : Service() {
    private val scope = MainScope()
    private lateinit var runner: UploadRunner
    private val manager get() = getSystemService(NotificationManager::class.java)

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        running = true
        createChannel()
        runner = UploadRunner(
            UploadHost.executor,
            rules,
            System::currentTimeMillis,
            { delay(it) },
            scope,
            object : UploadRunner.Screen {
                override fun update(notice: Notice) {
                    manager.notify(PROGRESS_ID, progress(notice, true))
                    warnOfBattery()
                }

                override fun end(notice: Notice?, startId: Int) = finish(notice, startId)

                override fun timedOut(unsent: Boolean) {
                    stopped(unsent)
                    stopForeground(STOP_FOREGROUND_REMOVE)
                    stopSelf()
                }
            },
            UploadHost.io,
        )
    }

    private val rules by lazy { PhoneRules(this, UploadHost.policy) }

    /** At 5% and not charging, said once; taken back when charging starts. */
    private fun warnOfBattery() {
        val level = rules.battery()
        if (level == null || level > 5) return manager.cancel(BATTERY_ID)
        val warning = builder().setContentTitle(text(R.string.upload_battery))
            .setContentText(text(R.string.upload_battery_text))
        manager.notify(BATTERY_ID, warning.build())
    }

    /** In the app's language, not the phone's; read each time, as Settings can change it. */
    private fun text(id: Int, vararg args: Any) = MainActivity.localized(this).resources.getString(id, *args)

    /** Creating it again only renames it. */
    private fun createChannel() = manager.createNotificationChannel(
        NotificationChannel(CHANNEL, text(R.string.upload_channel), NotificationManager.IMPORTANCE_LOW),
    )

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        createChannel()
        try {
            // Every start has to do this, including the ones from the notification's buttons.
            startForeground(PROGRESS_ID, progress(runner.last, true), ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC)
        } catch (refused: IllegalStateException) {
            // Android 15: today's time for dataSync is used up until the user opens the app.
            stopped()
            stopSelf(startId)
            return START_NOT_STICKY
        }
        manager.cancel(STOPPED_ID)
        runner.start(startId, intent?.action)
        return START_NOT_STICKY
    }

    private fun finish(end: Notice?, startId: Int) {
        if (end == null) stopped()
        if (end == null || end.phase == Phase.Done) {
            stopForeground(STOP_FOREGROUND_REMOVE)
        } else {
            // Paused, failed or waiting uses none of the day's time: leave an ordinary notification.
            stopForeground(STOP_FOREGROUND_DETACH)
            manager.notify(PROGRESS_ID, progress(end, false))
        }
        stopSelf(startId)
    }

    /** Android 15 and later, after 6 hours of dataSync in a day: stop within seconds or crash. */
    override fun onTimeout(startId: Int, fgsType: Int) = runner.timeout()

    override fun onDestroy() {
        running = false
        scope.cancel()
        super.onDestroy()
    }

    private fun builder() = Notification.Builder(this, CHANNEL)
        .setSmallIcon(R.drawable.ic_upload_notification)
        .setOnlyAlertOnce(true)
        .setContentIntent(
            PendingIntent.getActivity(this, 0, Intent(this, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE),
        )

    private fun progress(notice: Notice, running: Boolean): Notification {
        val title = when (notice.phase) {
            Phase.Sending -> R.string.upload_sending
            Phase.Paused -> R.string.upload_paused
            Phase.Waiting -> R.string.upload_waiting
            Phase.Failed -> R.string.upload_failed
            Phase.Done -> if (demo()) R.string.demo_nothing_sent else R.string.upload_done
        }
        // The same part arithmetic as the Uploads screen.
        val current = notice.current?.let { Upload(0, it.name, null, it.size, it.sent) }
        // A file name shows on the lock screen: never with the app lock on, and only while sending,
        // as a notification left behind is not rewritten when the lock is turned on.
        val name = current?.name?.takeIf {
            running && notice.phase == Phase.Sending && !hidesName()
        }
        val detail = if (current == null) {
            text(R.string.upload_left, notice.left, notice.percent)
        } else {
            val parts = MainActivity.localized(this).resources
                .getQuantityString(R.plurals.parts, current.parts, current.partsSent, current.parts)
            listOf(text(R.string.percent, current.percent), parts).joinToString(" · ")
        }
        val percent = current?.percent ?: notice.percent
        if (name == null) return progress(notice, running, text(title), detail, percent).build()
        // What a locked phone shows when Android is set to hide sensitive content: no file name.
        return progress(notice, running, name, "${text(title)} · $detail", percent)
            .setVisibility(Notification.VISIBILITY_PRIVATE)
            .setPublicVersion(progress(notice, running, text(title), detail, percent).build())
            .build()
    }

    /** Never with the app lock on; on a locked phone unless the owner allowed it. */
    private fun hidesName(): Boolean {
        val prefs = getSharedPreferences(MainActivity.PREFS, MODE_PRIVATE)
        return prefs.getBoolean(MainActivity.APP_LOCK, false) ||
            prefs.getBoolean(MainActivity.HIDE_NAME, true) &&
            getSystemService(KeyguardManager::class.java).isKeyguardLocked
    }

    private fun progress(
        notice: Notice,
        running: Boolean,
        title: String,
        detail: String,
        percent: Int,
    ): Notification.Builder {
        val builder = builder()
            .setContentTitle(title)
            .setContentText(detail)
            .setProgress(100, percent, false)
            .setOngoing(running)
            .markDemo()
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            builder.setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE)
        }
        when (notice.phase) {
            Phase.Sending -> builder.addAction(button(PAUSE, R.string.upload_pause))
            Phase.Paused -> builder.addAction(button(RESUME, R.string.upload_resume))
            Phase.Waiting, Phase.Failed -> builder.addAction(button(RETRY, R.string.upload_retry))
            Phase.Done -> {}
        }
        return builder
    }

    /**
     * The invented queue sends nothing, and every notification of it has to say so. An empty one is
     * also what a new process holds before a drive is opened: that claims nothing.
     */
    private fun demo() = (UploadHost.executor as? FakeUploadExecutor)?.uploads()?.isNotEmpty() == true

    private fun Notification.Builder.markDemo() = apply {
        if (demo()) setSubText(text(R.string.demo_nothing_sent))
    }

    private fun button(action: String, label: Int): Notification.Action {
        val intent = Intent(this, UploadService::class.java).setAction(action)
        // A tap on a notification may start a foreground service from the background.
        val pending = PendingIntent.getForegroundService(this, 0, intent, PendingIntent.FLAG_IMMUTABLE)
        return Notification.Action.Builder(null, text(label), pending).build()
    }

    /** The system or an error ended the sending: only the app can start it again. */
    private fun stopped(unsent: Boolean = false) {
        val builder = builder().setContentTitle(text(R.string.upload_stopped)).setAutoCancel(true).markDemo()
        if (unsent) {
            val warning = text(R.string.upload_stopped_unsent)
            builder.setContentText(warning).setStyle(Notification.BigTextStyle().bigText(warning))
        }
        manager.notify(STOPPED_ID, builder.build())
    }

    companion object {
        @Volatile var running = false
            private set

        /** Removes what a paused, failed or waiting queue left in the shade. */
        fun clearProgress(context: Context) =
            context.getSystemService(NotificationManager::class.java).cancel(PROGRESS_ID)

        /** Call while an activity is visible. False: Android refused. */
        fun start(context: Context): Boolean = try {
            context.startForegroundService(Intent(context, UploadService::class.java)) != null
        } catch (refused: IllegalStateException) {
            false
        }
    }
}
