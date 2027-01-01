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
import io.github.bielxdh3.telefs.JobEnd
import io.github.bielxdh3.telefs.LiveJobs
import io.github.bielxdh3.telefs.MainActivity
import io.github.bielxdh3.telefs.R
import io.github.bielxdh3.telefs.RunningJob
import io.github.bielxdh3.telefs.Upload
import io.github.bielxdh3.telefs.ui.jobTitle
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

private const val CHANNEL = "uploads"
private const val PROGRESS_ID = 1
private const val STOPPED_ID = 2
private const val BATTERY_ID = 3
private const val JOB_ID = 4
private const val JOB_STOPPED_ID = 5
private const val JOB_CHANNEL = "zip"
private const val JOB = "job"
private const val CANCEL_JOB = "cancel_job"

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
 * Also keeps the process alive while a ZIP job runs, see [LiveJobs]: the two do not stop each other.
 *
 * Sends the queue in the foreground. Start it with [start], only from a visible activity. It is not
 * restarted by the system: after the process dies, the queue resumes when the user opens the app.
 */
class UploadService : Service() {
    private val scope = MainScope()
    private lateinit var runner: UploadRunner
    private val manager get() = getSystemService(NotificationManager::class.java)

    /** The queue is being sent; else the service is here for a ZIP job alone, if at all. */
    private var uploading = false
        set(value) {
            field = value
            running = value
        }
    private var lastStart = 0

    /** Which of the two notifications holds the service in the foreground. */
    private var front = 0
    private var ticking: Job? = null

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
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
                    uploading = false
                    stopped(unsent)
                    if (LiveJobs.jobs.isEmpty()) {
                        stopForeground(STOP_FOREGROUND_REMOVE)
                        stopSelf()
                    } else {
                        // One begun while the sending was stopping: it keeps the service.
                        front = 0
                        showJobs()
                        manager.cancel(PROGRESS_ID)
                    }
                }
            },
            UploadHost.io,
        )
        LiveJobs.changed = {
            showJobs()
            if (LiveJobs.jobs.isEmpty()) {
                stopForeground(STOP_FOREGROUND_REMOVE)
                stopSelf(lastStart)
            }
        }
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

    /** Creating them again only renames them. */
    private fun createChannel() {
        for ((id, name) in listOf(CHANNEL to R.string.upload_channel, JOB_CHANNEL to R.string.zipjob_channel)) {
            manager.createNotificationChannel(NotificationChannel(id, text(name), NotificationManager.IMPORTANCE_LOW))
        }
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        createChannel()
        lastStart = startId
        val action = intent?.action
        if (action == PAUSE) LiveJobs.jobs.forEach { it.cancel() }
        val sends = action != JOB && action != CANCEL_JOB
        try {
            // Every start has to do this, including the ones from the notification's buttons.
            if (sends || uploading) {
                foreground(PROGRESS_ID, progress(runner.last, true))
            } else {
                val job = LiveJobs.jobs.firstOrNull()
                foreground(JOB_ID, job?.let(::jobProgress) ?: jobBuilder().setContentTitle(text(R.string.zipjob_stopped)).build())
            }
        } catch (refused: IllegalStateException) {
            // Android 15: today's time for dataSync is used up until the user opens the app.
            stopJobs(JobEnd.TimeUp)
            if (sends) stopped()
            stopSelf(startId)
            return START_NOT_STICKY
        }
        if (sends) {
            manager.cancel(STOPPED_ID)
            uploading = true
            runner.start(startId, action)
        }
        showJobs()
        return START_NOT_STICKY
    }

    private fun foreground(id: Int, notification: Notification) {
        startForeground(id, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC)
        front = id
    }

    /** Puts the oldest job in the shade, and leaves the foreground when nothing is left to do. */
    private fun showJobs() {
        val job = LiveJobs.jobs.firstOrNull()
        if (job == null) {
            ticking?.cancel()
            manager.cancel(JOB_ID)
            if (!uploading) {
                stopForeground(STOP_FOREGROUND_REMOVE)
                stopSelf(lastStart)
            }
            return
        }
        if (ticking?.isActive != true) {
            ticking = scope.launch {
                while (true) {
                    delay(1_000)
                }
            }
        }
        if (uploading || front == JOB_ID) {
            manager.notify(JOB_ID, jobProgress(job))
        } else {
            foreground(JOB_ID, jobProgress(job))
        }
    }

    /** Android ends the jobs: each cleans up after itself, and says why at the next opening. */
    private fun stopJobs(how: JobEnd) {
        val stopping = LiveJobs.jobs.toList()
        if (stopping.isEmpty()) return
        // Not shown one by one as each goes: the foreground may no longer be allowed.
        LiveJobs.changed = {}
        ticking?.cancel()
        stopping.forEach { it.stop(how) }
        manager.cancel(JOB_ID)
        LiveJobs.changed = ::showJobs
        val warning = jobBuilder().setContentTitle(text(R.string.zipjob_stopped))
            .setContentText(text(R.string.zipjob_stopped_text)).setAutoCancel(true)
        manager.notify(JOB_STOPPED_ID, warning.build())
    }

    private fun finish(end: Notice?, startId: Int) {
        uploading = false
        if (end == null) stopped()
        val done = end == null || end.phase == Phase.Done
        if (false) {
            // The job takes the foreground; what is left of the uploads is an ordinary notification.
            front = 0
            showJobs()
            if (done) manager.cancel(PROGRESS_ID) else manager.notify(PROGRESS_ID, progress(end!!, false))
            return
        }
        if (done) {
            stopForeground(STOP_FOREGROUND_REMOVE)
        } else {
            // Paused, failed or waiting uses none of the day's time: leave an ordinary notification.
            stopForeground(STOP_FOREGROUND_DETACH)
            manager.notify(PROGRESS_ID, progress(end!!, false))
        }
        stopSelf(maxOf(startId, lastStart))
    }

    /** Android 15 and later, after 6 hours of dataSync in a day: stop within seconds or crash. */
    override fun onTimeout(startId: Int, fgsType: Int) {
        // Read first: with the jobs gone and nothing to send, the service stops by itself.
        val sending = uploading
        stopJobs(JobEnd.TimeUp)
        if (sending) {
            runner.timeout()
        } else {
            stopped()
            stopForeground(STOP_FOREGROUND_REMOVE)
            stopSelf()
        }
    }

    override fun onDestroy() {
        uploading = false
        LiveJobs.changed = {}
        scope.cancel()
        super.onDestroy()
    }

    private fun jobBuilder() = Notification.Builder(this, JOB_CHANNEL)
        .setSmallIcon(R.drawable.ic_upload_notification)
        .setOnlyAlertOnce(true)
        .setContentIntent(open(null))

    /** The app, at the job [kind] when there is one. */
    private fun open(kind: String?) = PendingIntent.getActivity(
        this,
        if (kind == null) 0 else 1,
        Intent(this, MainActivity::class.java)
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP)
            .apply { if (kind != null) putExtra(JOB_EXTRA, kind) },
        PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
    )

    private fun jobProgress(job: RunningJob): Notification {
        val title = text(jobTitle(job.kind))
        val percent = job.percent()
        val shown = text(R.string.zipjob_percent, percent)
        val cancel = Intent(this, UploadService::class.java).setAction(CANCEL_JOB).putExtra(JOB, job.id)
        val button = Notification.Action.Builder(
            null,
            text(R.string.zipjob_cancel),
            PendingIntent.getForegroundService(this, 1, cancel, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT),
        ).build()
        fun notification(heading: String, detail: String) = jobBuilder()
            .setContentTitle(heading)
            .setContentText(detail)
            .setContentIntent(open(job.kind.name))
            .setProgress(100, percent, false)
            .setOngoing(true)
            .addAction(button)
            .apply {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                    setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE)
                }
            }
        val name = job.name().takeIf { it.isNotEmpty() }
            ?: return notification(title, shown).build()
        return notification(name, "$title · $shown")
            .setVisibility(Notification.VISIBILITY_PRIVATE)
            .setPublicVersion(notification(name, shown).build())
            .build()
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
        /** The queue is being sent. */
        @Volatile var running = false
            private set

        /** In the intent that opens the app from a job's notification: its kind. */
        const val JOB_EXTRA = "zip_job"

        /** For a ZIP job that began. Call while an activity is visible. False: Android refused. */
        fun startJob(context: Context): Boolean = try {
            context.startForegroundService(Intent(context, UploadService::class.java).setAction(JOB)) != null
        } catch (refused: IllegalStateException) {
            false
        }

        /** Removes a job's notification that a process which died left in the shade. */
        fun clearJob(context: Context) {
            if (LiveJobs.jobs.isEmpty()) context.getSystemService(NotificationManager::class.java).cancel(JOB_ID)
        }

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
