package io.github.bielxdh3.telefs

import android.app.job.JobParameters
import android.app.job.JobService
import android.content.Context

/** Folder backup with the app closed and after a restart. Off until the person turns it on. */
object BackgroundBackup {
    fun isOn(context: Context): Boolean = false

    fun set(context: Context, on: Boolean) = Unit

    /** The system drops the job when the app is force-stopped: the next opening puts it back. */
    fun ensure(context: Context) = Unit

    /** One run with no screen. Nothing is even opened while the Wi-Fi or battery rules hold. */
    suspend fun run(allowed: () -> Boolean, model: () -> AppModel, send: suspend () -> Unit) = Unit
}

class BackupJob : JobService() {
    override fun onStartJob(params: JobParameters) = false

    override fun onStopJob(params: JobParameters) = false
}
