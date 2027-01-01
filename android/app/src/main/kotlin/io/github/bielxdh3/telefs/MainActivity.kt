package io.github.bielxdh3.telefs

import android.annotation.SuppressLint
import android.app.KeyguardManager
import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.content.res.Configuration
import android.net.ConnectivityManager
import android.net.Network
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.PowerManager
import android.os.SystemClock
import android.provider.Settings
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.result.contract.ActivityResultContracts
import androidx.activity.viewModels
import androidx.core.content.IntentCompat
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
import java.io.FileOutputStream
import java.io.IOException
import java.util.Locale

private const val SESSION = "session"

private const val SAVING = "saving"
private const val SAVING_FROM = "savingFrom"

class AppViewModel(private val saved: SavedStateHandle) : ViewModel() {
    /** The file the system picker is choosing a place for. */
    var saving: Int?
        get() = saved[SAVING]
        set(value) {
            saved[SAVING] = value
        }

    /** The drive [saving] is a file of. */
    var savingFrom: String?
        get() = saved[SAVING_FROM]
        set(value) {
            saved[SAVING_FROM] = value
        }

    /** A finished copy waiting for the app to be on screen, where Android lets it open the share sheet. */
    var ready: File? = null

    // One thread, so that what the screen asks of the queue happens in the order it was asked.
    val model = AppModel(
        repository = Backend.repository ?: FakeRepository(),
        login = Backend.login,
        executor = UploadHost.executor,
        onOffline = { UploadHost.offline = it },
        scope = viewModelScope,
        io = UploadHost.io.limitedParallelism(1),
        copies = UploadHost.io,
        proxyIo = UploadHost.io.limitedParallelism(1),
        room = Backend.room,
        sends = Backend.sends,
        backups = Backend.backups,
        phone = Backend.phone,
        maySend = Backend.maySend,
        marks = Backend.marks,
        thumbnailMode = Backend.thumbnailMode,
        metered = Backend.metered,
        kept = Backend.kept,
        dropPartial = Backend.dropPartial,
        jobs = Backend.jobs,
        // Counts the time the phone sleeps, which the sleep timer is about.
        uptime = SystemClock::elapsedRealtime,
    )
    var state by mutableStateOf(model.state)
        private set

    private var appLock: AppLock? = null

    private var updater: Updater? = null

    override fun onCleared() {
        if (BackgroundBackup.screens === model) BackgroundBackup.screens = null
    }

    /** Looks for a newer release once, when the screens first appear. */
    fun updater(context: Context): Updater =
        updater ?: Updater(context.applicationContext, viewModelScope).also { updater = it; it.check() }

    /** Who is waiting for Android 10's screen lock screen to answer. */
    var asked: ((Boolean) -> Unit)? = null

    /** Lives as long as the screens do, so a new process starts locked and a rotation does not. */
    fun lock(context: Context): AppLock = appLock ?: run {
        val app = context.applicationContext
        val prefs = app.getSharedPreferences(MainActivity.PREFS, Context.MODE_PRIVATE)
        AppLock(
            prefs.getBoolean(MainActivity.APP_LOCK, false),
            { app.getSystemService(KeyguardManager::class.java).isDeviceSecure },
            SystemClock::elapsedRealtime,
            prefs.getLong("lockDelay", LOCK_AFTER_MS),
            { prefs.edit().putLong("lockDelay", it).apply() },
        ) {
            prefs.edit().putBoolean(MainActivity.APP_LOCK, it).apply()
            // With "hide the drive" on, the lock changes what the system's picker lists.
            TeleFsDocumentsProvider.changed(app)
        }.also { appLock = it }
    }

    init {
        model.onChange = {
            state = it
            saved[SESSION] = model.session
        }
        BackgroundBackup.screens = model
        // A real session is what Telegram and the disk say it is, not what was on screen.
        if (Backend.login == null) model.restore(saved[SESSION]) else model.start()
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
        if (viewModel.lock(this).locked) {
            viewModel.model.saving(id) { throw IOException("The app is locked") }
            return@registerForActivityResult
        }
        val app = applicationContext
        val from = viewModel.savingFrom
        // So that the downloads list can still open it after a restart, and a half-written one be removed.
        val access = Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION
        runCatching { app.contentResolver.takePersistableUriPermission(document, access) }
        viewModel.model.saving(id, document.toString()) { saveDocument(app, id, document, from) }
    }

    private val zipPicker = registerForActivityResult(ActivityResultContracts.StartActivityForResult()) { result ->
        val document = result.data?.data?.takeIf { result.resultCode == RESULT_OK }
            ?: return@registerForActivityResult
        val app = applicationContext
        // Closed behind the picker, what the ZIP was of is gone: the empty file it made goes too.
        if (!viewModel.model.zipAsked) return@registerForActivityResult dropPartialDocument(app, document.toString(), 1)
        if (viewModel.lock(this).locked) {
            viewModel.model.zipTo(document.toString()) { throw IOException("The app is locked") }
            return@registerForActivityResult
        }
        val access = Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION
        runCatching { app.contentResolver.takePersistableUriPermission(document, access) }
        viewModel.model.zipTo(document.toString()) { write ->
            fillDocument(app, document) { write(FileOutputStream(it.fileDescriptor)) }
        }
    }

    // Android 10's way to ask for the screen lock. With no one waiting, the activity that asked was
    // destroyed behind that screen: a confirmed owner is still let in, or the app would ask for ever.
    private val screenLock = registerForActivityResult(ActivityResultContracts.StartActivityForResult()) { result ->
        val done = viewModel.asked
        viewModel.asked = null
        val confirmed = result.resultCode == RESULT_OK
        if (done != null) done(confirmed) else if (confirmed) viewModel.lock(this).unlocked()
    }

    override fun attachBaseContext(base: Context) = super.attachBaseContext(localized(base))

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        // Before the view model is first read: it is built over this.
        Backend.connect(this)
        // Also before the view model is built: it reads the sends a background run may still be writing.
        BackgroundBackup.yieldToScreens()
        BackgroundBackup.ensure(this)
        viewModel.model.onUploadAction = { added ->
            // Only a new upload asks for notifications; the answer starts the service below.
            // A background backup can add files with this activity stopped: nothing is asked then.
            val ask = added && lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED)
            if (!ask || !askForUploadNotifications(0)) {
                UploadService.start(this)
                if (ask) askBatteryExemption()
            }
        }
        viewModel.model.onEmptyQueue = { UploadService.clearProgress(this) }
        viewModel.model.onZipJob = {
            if (lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED)) askForUploadNotifications(ASK_FOR_JOB)
        }
        UploadService.clearJob(this)
        viewModel.model.reconcile()
        val lock = viewModel.lock(this)
        viewModel.model.onSave = { file ->
            viewModel.saving = file.id
            // The screen's drive, not the open one: a background run may open another at any moment.
            viewModel.savingFrom = viewModel.model.screenKey ?: ExportHost.openDrive()
            try {
                picker.launch(createDocument(viewModel.model.offeredName(file.name)))
            } catch (_: ActivityNotFoundException) {
                viewModel.saving = null
                viewModel.model.saving(file.id) { throw IOException("No app can create documents") }
            }
        }
        viewModel.model.onSaveZip = { name ->
            try {
                zipPicker.launch(createDocument(name))
            } catch (_: ActivityNotFoundException) {
                Toast.makeText(this, R.string.download_no_app, Toast.LENGTH_LONG).show()
            }
        }
        viewModel.model.onOpenDownload = { openDocument(this, it.document, it.name) }
        viewModel.model.onShareReady = {
            viewModel.ready = it
            handOut()
        }
        lifecycle.addObserver(LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_START) {
                handOut()
                viewModel.model.backUp()
                viewModel.updater(this).shown(true)
            } else if (event == Lifecycle.Event.ON_STOP) {
                // A folder switched to offline while the app was open needs the job.
                BackgroundBackup.ensure(this)
                viewModel.updater(this).shown(false)
            }
        })
        val app = applicationContext
        viewModel.model.onShare = { file ->
            val name = viewModel.model.offeredName(file.name)
            val held = ExportHost.hold()
            val from = viewModel.model.screenKey
            viewModel.model.sharing(file) { shareCopy(app, file.id, name, held, from) }
        }
        viewModel.model.onCopy = { copyImage(app, it) }
        viewModel.model.hasDefaultApp = { hasDefaultApp(app, it) }
        viewModel.model.onSignOut = {
            viewModel.ready = null
            clearCopiedImage(app)
            deleteShares(app, 0)
        }
        viewModel.model.onDriveGone = {
            viewModel.ready = null
            clearCopiedImage(app)
            deleteShares(app, 0)
        }
        // Turning the phone comes through here: the copy on screen is not an old one.
        viewModel.model.state.viewer?.parentFile?.setLastModified(System.currentTimeMillis())
        deleteShares(app, SHARE_KEPT_MS)
        val updater = viewModel.updater(this)
        setContent { App(viewModel.model, viewModel.state, lock, updater, ::ask) }
        // Once: not again when the activity is recreated or reopened from the recent apps.
        val old = savedInstanceState != null || intent.flags and Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY != 0
        if (!old) {
            takeShared(intent)
            showJob(intent)
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        takeShared(intent)
        showJob(intent)
    }

    private fun showJob(intent: Intent) {
        viewModel.model.showJob(intent.getStringExtra(UploadService.JOB_EXTRA) ?: return)
    }

    private fun takeShared(intent: Intent) {
        val uris = when (intent.action) {
            Intent.ACTION_SEND ->
                listOfNotNull(IntentCompat.getParcelableExtra(intent, Intent.EXTRA_STREAM, Uri::class.java))
            Intent.ACTION_SEND_MULTIPLE ->
                IntentCompat.getParcelableArrayListExtra(intent, Intent.EXTRA_STREAM, Uri::class.java).orEmpty()
            else -> return
        }
        // Only what another app hands over: a path or the app's own content would have it upload
        // what the sender cannot read.
        val others = uris.filter {
            it.scheme == "content" && !it.authority.orEmpty().substringAfterLast('@').startsWith(packageName)
        }
        if (others.isEmpty()) return
        val resolver = applicationContext.contentResolver
        viewModel.model.receive { pickedFiles(resolver, others) }
    }

    /**
     * Android 10's own prompt cannot be relied on to offer the screen lock when no biometric is
     * enrolled, which would leave the owner locked out. Its screen lock screen takes either.
     */
    private fun ask(title: String, done: (Boolean) -> Unit): () -> Unit {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) return authenticate(title, done)
        @Suppress("DEPRECATION")
        val intent = getSystemService(KeyguardManager::class.java).createConfirmDeviceCredentialIntent(title, null)
        try {
            if (intent == null) throw ActivityNotFoundException()
            viewModel.asked = done
            screenLock.launch(intent)
        } catch (_: ActivityNotFoundException) {
            viewModel.asked = null
            Toast.makeText(this, R.string.app_lock_needs_screen_lock, Toast.LENGTH_LONG).show()
            done(false)
        }
        // The system's screen is closed by the owner.
        return {}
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
        when {
            viewModel.model.copying -> viewModel.model.putOnClipboard(copy)
            viewModel.model.viewing -> viewCopy(this, copy)
            else -> sendCopy(this, copy)
        }
    }

    /** Reports on the main thread whether there is a network to reach Telegram with. */
    private val network = object : ConnectivityManager.NetworkCallback() {
        override fun onAvailable(network: Network) = viewModel.model.setOffline(false, holdUploads = false)

        override fun onLost(network: Network) = viewModel.model.setOffline(true, holdUploads = false)
    }

    override fun onStart() {
        super.onStart()
        val connectivity = getSystemService(ConnectivityManager::class.java)
        // With no network at all, nothing is ever reported.
        viewModel.model.setOffline(connectivity.activeNetwork == null, holdUploads = false)
        connectivity.registerDefaultNetworkCallback(network, Handler(Looper.getMainLooper()))
        viewModel.lock(this).started(getSharedPreferences(PREFS, MODE_PRIVATE).getBoolean(APP_LOCK, false))
        BackgroundBackup.shown()
        viewModel.model.foregrounded()
    }

    override fun onStop() {
        super.onStop()
        BackgroundBackup.hidden()
        getSystemService(ConnectivityManager::class.java).unregisterNetworkCallback(network)
        viewModel.lock(this).stopped()
    }

    // A refused permission does not stop the service, only its notification.
    override fun onRequestPermissionsResult(requestCode: Int, permissions: Array<String>, grantResults: IntArray) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        // A ZIP job asked: the service is up for it already, and nothing is said about the battery.
        if (requestCode == ASK_FOR_JOB) return
        UploadService.start(this)
        askBatteryExemption()
    }

    /** Asked on the first upload only: a refusal is final. */
    @SuppressLint("BatteryLife")
    private fun askBatteryExemption() {
        val prefs = getSharedPreferences(PREFS, MODE_PRIVATE)
        if (prefs.getBoolean(BATTERY_ASKED, false)) return
        prefs.edit().putBoolean(BATTERY_ASKED, true).apply()
        if (getSystemService(PowerManager::class.java).isIgnoringBatteryOptimizations(packageName)) return
        try {
            startActivity(
                Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS, Uri.parse("package:$packageName")),
            )
        } catch (_: ActivityNotFoundException) {
            // A phone without that screen keeps its battery rules.
        }
    }

    companion object {
        const val PREFS = "ui"
        const val LANGUAGE = "language"
        const val THEME = "theme"
        const val ASK_PASSWORD = "ask_drive_password"
        const val HIDE_DRIVE = "hide_drive"
        const val APP_LOCK = "app_lock"
        const val HIDE_NAME = "hide_name"
        private const val BATTERY_ASKED = "battery_asked"

        /** The request code of a ZIP job's question about notifications; uploads ask with 0. */
        private const val ASK_FOR_JOB = 1
        const val MOBILE_DATA = "mobile_data"
        const val BACKGROUND_BACKUP = "background_backup"
        const val THUMBNAILS = "thumbnails"
        const val TRASH_FOLDER = "trash_folder"
        const val VERIFY_UPLOADS = "verify_uploads"
        const val COMPRESS_OFFLINE = "compress_offline"
        const val CACHE_GB = "cache_gb"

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
