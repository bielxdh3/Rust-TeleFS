package io.github.bielxdh3.telefs

import android.app.ActivityManager
import android.content.Context
import android.net.ConnectivityManager
import android.provider.Settings
import io.github.bielxdh3.telefs.upload.BridgeUploadExecutor
import io.github.bielxdh3.telefs.upload.OpenDriveExecutor
import io.github.bielxdh3.telefs.upload.PhoneRules
import io.github.bielxdh3.telefs.upload.UploadHost
import io.github.bielxdh3.telefs.upload.UploadService
import java.io.File
import uniffi.telefs_android_bridge.AndroidBackend
import uniffi.telefs_android_bridge.BridgeException
import uniffi.telefs_android_bridge.Device
import uniffi.telefs_android_bridge.Login

/** The real account and drives: one for the process. */
object Backend {
    var login: Login? = null
        private set
    var repository: BridgeRepository? = null
        private set
    var documents: DriveDocuments? = null
        private set
    /** The free bytes where the drives keep their copies. */
    var room: () -> Long = { Long.MAX_VALUE }
        private set
    var sends: SendStore = NoSends
        private set
    var backups: BackupStore = NoBackups
        private set
    var phone = PhoneFolders { emptyList() }
        private set
    var maySend: () -> Boolean = { true }
        private set
    var marks: MarkStore = MemoryMarks()
        private set
    var thumbnailMode: () -> String = { Thumbnails.ON }
        private set
    var metered: () -> Boolean = { false }
        private set
    var kept: KeptFiles = NoKeptFiles
        private set
    var dropPartial: (Download) -> Unit = {}
    var jobs: JobWatch = NoJobWatch
        private set
    private var tried = false

    /**
     * Sets the app up over Telegram. A build without the project's API keys stays the
     * demonstration, and says so on screen.
     */
    @Synchronized
    fun connect(context: Context) {
        if (tried) return
        tried = true
        val app = context.applicationContext
        val private = app.noBackupFilesDir
        room = { private.usableSpace }
        sends = PrefSends(app)
        backups = PrefBackups(app)
        marks = PrefMarks(app)
        dropPartial = { dropPartialDocument(app, it.document, it.size) }
        phone = TreeFolders(app)
        jobs = PhoneJobs(app) { UploadService.startJob(app) }
        val ui = app.getSharedPreferences(MainActivity.PREFS, Context.MODE_PRIVATE)
        thumbnailMode = { ui.getString(MainActivity.THUMBNAILS, null) ?: Thumbnails.ON }
        metered = { app.getSystemService(ConnectivityManager::class.java).isActiveNetworkMetered }
        maySend = { PhoneRules(app, UploadHost.policy).maySend() }
        val memory = ActivityManager.MemoryInfo()
        app.getSystemService(ActivityManager::class.java).getMemoryInfo(memory)
        val boots = Settings.Global.getInt(app.contentResolver, Settings.Global.BOOT_COUNT, -1)
        val device = Device(
            memory.totalMem.toULong(),
            private.usableSpace.toULong(),
            boots.takeIf { it >= 0 }?.toUInt(),
        )
        val backend = try {
            AndroidBackend(File(private, "data").path, device, SessionStore(File(private, "session")))
        } catch (failure: BridgeException.Failed) {
            if (failure.code != "key_unavailable") throw failure
            return
        }
        val executor = OpenDriveExecutor()
        UploadHost.executor = executor
        lateinit var drives: BridgeRepository
        val prefs = app.getSharedPreferences(MainActivity.PREFS, Context.MODE_PRIVATE)
        val passwords = RememberedPasswords(
            SessionStore(File(private, "passwords")),
            { prefs.getBoolean(MainActivity.ASK_PASSWORD, true) },
            { prefs.edit().putBoolean(MainActivity.ASK_PASSWORD, it).apply() },
        )
        val registry = backend.drives()
        val keys = DriveKeys(File(private, "keys"))
        documents = DriveDocuments(registry, keys, passwords) {
            prefs.getBoolean(MainActivity.APP_LOCK, false) && prefs.getBoolean(MainActivity.HIDE_DRIVE, false)
        }
        val trashFolder = { prefs.getBoolean(MainActivity.TRASH_FOLDER, true) }
        val compressCopies = { prefs.getBoolean(MainActivity.COMPRESS_OFFLINE, false) }
        val store = KeptStore(File(private, "offline"), compressCopies) { ExportHost.hold() }
        kept = store
        // What a trusted phone needs to set a new password: apart from the session and the passwords.
        val recovery = SessionStore(File(private, "recovery"))
        drives = BridgeRepository(registry, keys, passwords, trashFolder, store, PrefHalfCopies(app), recovery, proxies = BridgeProxy(backend)) { drive ->
            executor.drive = drive?.let(::BridgeUploadExecutor)
            TeleFsDocumentsProvider.changed(app)
        }
        drives.setVerifyUploads(prefs.getBoolean(MainActivity.VERIFY_UPLOADS, true))
        drives.setReadCacheLimit(cacheBytes(prefs.getInt(MainActivity.CACHE_GB, DEFAULT_CACHE_GB)))
        drives.applySpeedLimits(prefs)
        ExportHost.exporter = FileExporter { id, dest -> drives.export(id, dest) }
        ExportHost.openDrive = { drives.openDrive }
        ExportHost.hold = {
            val held = drives.held() as BridgeRepository
            HeldDrive(held.openDrive) { id, dest -> held.export(id, dest) }
        }
        login = backend.login()
        repository = drives
    }
}
