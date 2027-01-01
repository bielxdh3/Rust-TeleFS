package io.github.bielxdh3.telefs

import android.app.job.JobInfo
import android.app.job.JobParameters
import android.app.job.JobScheduler
import android.app.job.JobService
import android.content.ComponentName
import android.content.Context
import io.github.bielxdh3.telefs.upload.PhoneRules
import io.github.bielxdh3.telefs.upload.UploadHost
import io.github.bielxdh3.telefs.upload.UploadLoop
import io.github.bielxdh3.telefs.upload.UploadService
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

private const val JOB = 1

// shortcut: looks once an hour; watching the folders for changes would not survive a restart.
private const val EVERY_MS = 60 * 60 * 1000L

/** Folder backup with the app closed and after a restart. Off until the person turns it on. */
object BackgroundBackup {
    /** The screens' model, while one lives in this process. Main thread only, as [running]. */
    var screens: AppModel? = null

    private var running: Job? = null

    private var visible = false

    /** Stops the run's own model at once: cancelling [running] takes effect only later. */
    private var release: () -> Unit = {}

    private fun prefs(context: Context) = context.getSharedPreferences(MainActivity.PREFS, Context.MODE_PRIVATE)

    private fun jobs(context: Context) = context.getSystemService(JobScheduler::class.java)

    fun isOn(context: Context) = prefs(context).getBoolean(MainActivity.BACKGROUND_BACKUP, false)

    fun set(context: Context, on: Boolean) {
        prefs(context).edit().putBoolean(MainActivity.BACKGROUND_BACKUP, on).apply()
        // Cancelling also stops a run that is under way.
        if (!on) jobs(context).cancel(JOB)
        ensure(context)
    }

    /** The system drops the job when the app is force-stopped: the next opening puts it back. */
    fun ensure(context: Context) {
        if (wanted(context) && jobs(context).getPendingJob(JOB) == null) schedule(context)
    }

    /** Folder backup is on, or a folder is kept offline and has to get what is new. */
    private fun wanted(context: Context) = isOn(context) || PrefMarks(context).folders.isNotEmpty()

    private fun schedule(context: Context) {
        val job = JobInfo.Builder(JOB, ComponentName(context, BackupJob::class.java))
            .setPeriodic(EVERY_MS)
            // Wi-Fi or mobile data is for PhoneRules to say, so that its switch applies at once.
            .setRequiredNetworkType(JobInfo.NETWORK_TYPE_ANY)
            .setPersisted(true)
        jobs(context).schedule(job.build())
    }

    /** One run with no screen. Nothing is even opened while the Wi-Fi or battery rules hold. */
    suspend fun run(allowed: () -> Boolean, model: () -> AppModel, send: suspend () -> Unit) {
        if (allowed()) model().backUpUnattended(send)
    }

    /** The app is on the screen. */
    fun shown() {
        visible = true
        yieldToScreens()
        // A run that went on while the app was away may have left another drive open.
        screens?.reloadSends()
        screens?.reclaim()
    }

    /** The app left the screen; its model may live on for long. */
    fun hidden() {
        visible = false
    }

    /**
     * Whose model a run works with. The screens' one stays on the person's drive, so it is used while
     * they look, or while it or the upload service is at work there; else a run has its [own], which
     * goes through every drive.
     */
    internal fun model(own: () -> AppModel, serving: Boolean = false): AppModel =
        screens?.takeIf { visible || serving || it.busy } ?: own()

    /** The screens are coming: the drive and the lists of sends become theirs. */
    fun yieldToScreens() {
        release()
        release = {}
        running?.cancel()
        running = null
    }

    internal fun start(context: Context, done: () -> Unit) {
        running = MainScope().launch {
            try {
                work(context.applicationContext)
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (failure: Exception) {
                // Out of reach, or a folder that does not answer: the next run tries again.
            } finally {
                done()
            }
        }
    }

    private suspend fun work(context: Context) {
        Backend.connect(context)
        val repository = Backend.repository ?: return
        val on = isOn(context)
        if (Backend.backups.folders.isEmpty() && Backend.marks.folders.isEmpty()) return
        // With folder backup off only the kept folders are fetched; a model at work is left to itself.
        if (!on && (UploadService.running || screens?.busy == true)) return
        val rules = PhoneRules(context, UploadHost.policy)
        val send: suspend () -> Unit = {
            // A running service already sends this queue.
            if (on && !UploadService.running) {
                UploadLoop(UploadHost.executor, rules, System::currentTimeMillis, { delay(it) }, UploadHost.io).run()
            }
        }
        val scope = CoroutineScope(Dispatchers.Main + SupervisorJob())
        var made: AppModel? = null
        // Paused before the scope goes, so what was sent is kept and nothing is written after.
        val stop = {
            made?.halt()
            scope.cancel()
        }
        release = stop
        try {
            run(rules::maySend, {
                val own = {
                    AppModel(
                        repository = repository,
                        login = Backend.login,
                        executor = UploadHost.executor,
                        scope = scope,
                        io = UploadHost.io.limitedParallelism(1),
                        copies = UploadHost.io,
                        room = Backend.room,
                        sends = Backend.sends,
                        backups = if (on) Backend.backups else NoBackups,
                        phone = Backend.phone,
                        maySend = Backend.maySend,
                        marks = Backend.marks,
                        metered = Backend.metered,
                        kept = Backend.kept,
                    ).also { made = it }
                }
                if (on) model(own, UploadService.running) else own()
            }, send)
        } finally {
            stop()
        }
    }
}

/** The system's scheduler starts this, also in a process with no screen. */
class BackupJob : JobService() {
    override fun onStartJob(params: JobParameters): Boolean {
        BackgroundBackup.start(this) { jobFinished(params, false) }
        return true
    }

    // Stopped by the system: the next period goes on from what was sent.
    override fun onStopJob(params: JobParameters): Boolean {
        BackgroundBackup.yieldToScreens()
        return false
    }
}
