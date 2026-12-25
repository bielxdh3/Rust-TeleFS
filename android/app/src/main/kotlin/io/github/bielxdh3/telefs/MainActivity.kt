package io.github.bielxdh3.telefs

import android.app.KeyguardManager
import android.content.Context
import android.content.res.Configuration
import android.os.Bundle
import android.os.SystemClock
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.viewModels
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.SavedStateHandle
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import io.github.bielxdh3.telefs.ui.App
import io.github.bielxdh3.telefs.ui.authenticate
import io.github.bielxdh3.telefs.upload.UploadHost
import io.github.bielxdh3.telefs.upload.UploadService
import io.github.bielxdh3.telefs.upload.askForUploadNotifications
import java.util.Locale
import kotlinx.coroutines.Dispatchers

private const val SESSION = "session"

class AppViewModel(saved: SavedStateHandle) : ViewModel() {
    // One thread, so that what the screen asks of the queue happens in the order it was asked.
    val model = AppModel(
        executor = UploadHost.executor,
        onOffline = { UploadHost.offline = it },
        scope = viewModelScope,
        io = Dispatchers.IO.limitedParallelism(1),
    )
    var state by mutableStateOf(model.state)
        private set

    private var appLock: AppLock? = null

    /** Lives as long as the screens do, so a new process starts locked and a rotation does not. */
    fun lock(context: Context): AppLock = appLock ?: run {
        val app = context.applicationContext
        val prefs = app.getSharedPreferences(MainActivity.PREFS, Context.MODE_PRIVATE)
        AppLock(
            prefs.getBoolean(MainActivity.APP_LOCK, false),
            { app.getSystemService(KeyguardManager::class.java).isDeviceSecure },
            SystemClock::elapsedRealtime,
        ) { prefs.edit().putBoolean(MainActivity.APP_LOCK, it).apply() }.also { appLock = it }
    }

    init {
        model.onChange = {
            state = it
            saved[SESSION] = model.session
        }
        model.restore(saved[SESSION])
    }
}

class MainActivity : ComponentActivity() {
    private val viewModel: AppViewModel by viewModels()

    override fun attachBaseContext(base: Context) = super.attachBaseContext(localized(base))

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        viewModel.model.onUploadAction = { added ->
            // Only a new upload asks for notifications; the answer starts the service below.
            if (!added || !askForUploadNotifications(0)) UploadService.start(this)
        }
        viewModel.model.onEmptyQueue = { UploadService.clearProgress(this) }
        viewModel.model.reconcile()
        val lock = viewModel.lock(this)
        setContent { App(viewModel.model, viewModel.state, lock, ::authenticate) }
    }

    override fun onStart() {
        super.onStart()
        viewModel.lock(this).started()
        viewModel.model.foregrounded()
    }

    override fun onStop() {
        super.onStop()
        viewModel.lock(this).stopped()
    }

    // A refused permission does not stop the service, only its notification.
    override fun onRequestPermissionsResult(requestCode: Int, permissions: Array<String>, grantResults: IntArray) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        UploadService.start(this)
    }

    companion object {
        const val PREFS = "ui"
        const val LANGUAGE = "language"
        const val THEME = "theme"
        const val APP_LOCK = "app_lock"

        /** [base] in the language picked in Settings; empty follows the phone. */
        fun localized(base: Context): Context {
            val tag = base.getSharedPreferences(PREFS, MODE_PRIVATE).getString(LANGUAGE, "").orEmpty()
            if (tag.isEmpty()) return base
            val configuration = Configuration(base.resources.configuration)
            configuration.setLocale(Locale.forLanguageTag(tag))
            return base.createConfigurationContext(configuration)
        }
    }
}
