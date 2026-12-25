package io.github.bielxdh3.telefs

import android.app.KeyguardManager
import android.content.ActivityNotFoundException
import android.content.Context
import android.content.res.Configuration
import android.os.Bundle
import android.os.SystemClock
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.result.contract.ActivityResultContracts
import androidx.activity.viewModels
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.SavedStateHandle
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import io.github.bielxdh3.telefs.ui.App
import io.github.bielxdh3.telefs.ui.authenticate
import io.github.bielxdh3.telefs.upload.UploadHost
import io.github.bielxdh3.telefs.upload.UploadService
import io.github.bielxdh3.telefs.upload.askForUploadNotifications
import java.io.File
import java.io.IOException
import java.util.Locale

private const val SESSION = "session"

private const val SAVING = "saving"

class AppViewModel(private val saved: SavedStateHandle) : ViewModel() {
    /** The file the system picker is choosing a place for. */
    var saving: Int?
        get() = saved[SAVING]
        set(value) {
            saved[SAVING] = value
        }

    /** A finished copy waiting for the app to be on screen, where Android lets it open the share sheet. */
    var ready: File? = null

    // One thread, so that what the screen asks of the queue happens in the order it was asked.
    val model = AppModel(
        executor = UploadHost.executor,
        onOffline = { UploadHost.offline = it },
        scope = viewModelScope,
        io = UploadHost.io.limitedParallelism(1),
        copies = UploadHost.io,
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

    // Registered by the activity, not by a screen, so that the answer arrives whatever is showing.
    private val picker = registerForActivityResult(ActivityResultContracts.StartActivityForResult()) { result ->
        val id = viewModel.saving ?: return@registerForActivityResult
        viewModel.saving = null
        val document = result.data?.data?.takeIf { result.resultCode == RESULT_OK }
            ?: return@registerForActivityResult
        val app = applicationContext
        viewModel.model.saving(id) { saveDocument(app, id, document) }
    }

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
        viewModel.model.onSave = { file ->
            viewModel.saving = file.id
            try {
                picker.launch(createDocument(viewModel.model.offeredName(file.name)))
            } catch (_: ActivityNotFoundException) {
                viewModel.saving = null
                viewModel.model.saving(file.id) { throw IOException("No app can create documents") }
            }
        }
        viewModel.model.onShareReady = {
            viewModel.ready = it
            handOut()
        }
        lifecycle.addObserver(LifecycleEventObserver { _, event -> if (event == Lifecycle.Event.ON_START) handOut() })
        val app = applicationContext
        viewModel.model.onShare = { file ->
            val name = viewModel.model.offeredName(file.name)
            viewModel.model.sharing(file) { shareCopy(app, file.id, name) }
        }
        viewModel.model.onSignOut = {
            viewModel.ready = null
            deleteShares(app, 0)
        }
        deleteShares(app, SHARE_KEPT_MS)
        setContent { App(viewModel.model, viewModel.state, lock, ::authenticate) }
    }

    private fun handOut() {
        val copy = viewModel.ready ?: return
        // The share sheet names the file, so a copy that is ready after the app locked goes nowhere.
        if (viewModel.lock(this).locked) {
            viewModel.ready = null
            copy.parentFile?.deleteRecursively()
            return
        }
        if (!lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED)) return
        viewModel.ready = null
        if (!copy.exists()) return
        // The hour the receiver has starts now.
        copy.parentFile?.setLastModified(System.currentTimeMillis())
        sendCopy(this, copy)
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
