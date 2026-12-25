package io.github.bielxdh3.telefs.upload

import android.Manifest
import android.app.Activity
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
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull

private const val CHANNEL = "uploads"
private const val PROGRESS_ID = 1
private const val STOPPED_ID = 2

/** What the service works with. The bridge replaces the fake here. */
object UploadHost {
    var executor: UploadExecutor = FakeUploadExecutor { delay(it) }

    /** The offline switch in Settings, which stands in for having no network. */
    @Volatile var offline = false
    var policy = UploadPolicy { !offline }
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
    private var sending: Job? = null
    private var lastStart = 0
    private var acting = 0

    // What startForeground shows before the executor has been read off the main thread.
    private var last = Notice(Phase.Sending, 0, 0)
    private val manager get() = getSystemService(NotificationManager::class.java)

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        val channel = NotificationChannel(CHANNEL, getString(R.string.upload_channel), NotificationManager.IMPORTANCE_LOW)
        manager.createNotificationChannel(channel)
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        lastStart = startId
        try {
            // Every start has to do this, including the ones from the notification's buttons.
            startForeground(PROGRESS_ID, progress(last, true), ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC)
        } catch (refused: IllegalStateException) {
            // Android 15: today's time for dataSync is used up until the user opens the app.
            stopped()
            stopSelf(startId)
            return START_NOT_STICKY
        }
        manager.cancel(STOPPED_ID)
        acting++
        scope.launch {
            try {
                show(act(UploadHost.executor, intent?.action))
            } finally {
                acting--
            }
            if (sending?.isActive != true) sending = scope.launch { send() }
        }
        return START_NOT_STICKY
    }

    private fun show(notice: Notice) {
        last = notice
        manager.notify(PROGRESS_ID, progress(notice, true))
    }

    private suspend fun send() {
        val ticker = scope.launch {
            while (true) {
                delay(1_000)
                show(act(UploadHost.executor, null))
            }
        }
        val end = try {
            UploadLoop(UploadHost.executor, UploadHost.policy, System::currentTimeMillis) { delay(it) }.run()
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (failure: Exception) {
            stopped()
            null
        } finally {
            ticker.cancel()
        }
        // A start still being handled sends again: stopping now would drop it.
        if (acting > 0) return
        if (end == null || end.phase == Phase.Done) {
            stopForeground(STOP_FOREGROUND_REMOVE)
        } else {
            // Paused, failed or waiting uses none of the day's time: leave an ordinary notification.
            stopForeground(STOP_FOREGROUND_DETACH)
            manager.notify(PROGRESS_ID, progress(end, false))
        }
        stopSelf(lastStart)
    }

    /** Android 15 and later, after 6 hours of dataSync in a day: stop within seconds or crash. */
    override fun onTimeout(startId: Int, fgsType: Int) {
        val job = sending
        job?.cancel()
        scope.launch {
            withTimeoutOrNull(3_000) {
                job?.join()
                withContext(Dispatchers.IO) { UploadHost.executor.stopUploads() }
            }
            stopped()
            stopForeground(STOP_FOREGROUND_REMOVE)
            stopSelf()
        }
    }

    override fun onDestroy() {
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
            Phase.Done -> R.string.upload_done
        }
        val builder = builder()
            .setContentTitle(getString(title))
            .setContentText(getString(R.string.upload_left, notice.left, notice.percent))
            .setProgress(100, notice.percent, false)
            .setOngoing(running)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            builder.setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE)
        }
        when (notice.phase) {
            Phase.Sending -> builder.addAction(button(PAUSE, R.string.upload_pause))
            Phase.Paused -> builder.addAction(button(RESUME, R.string.upload_resume))
            Phase.Waiting, Phase.Failed -> builder.addAction(button(RETRY, R.string.upload_retry))
            Phase.Done -> {}
        }
        return builder.build()
    }

    private fun button(action: String, label: Int): Notification.Action {
        val intent = Intent(this, UploadService::class.java).setAction(action)
        // A tap on a notification may start a foreground service from the background.
        val pending = PendingIntent.getForegroundService(this, 0, intent, PendingIntent.FLAG_IMMUTABLE)
        return Notification.Action.Builder(null, getString(label), pending).build()
    }

    /** The system or an error ended the sending: only the app can start it again. */
    private fun stopped() = manager.notify(
        STOPPED_ID,
        builder().setContentTitle(getString(R.string.upload_stopped)).setAutoCancel(true).build(),
    )

    companion object {
        /** Call while an activity is visible. False: Android refused. */
        fun start(context: Context): Boolean = try {
            context.startForegroundService(Intent(context, UploadService::class.java)) != null
        } catch (refused: IllegalStateException) {
            false
        }
    }
}
