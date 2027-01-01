package io.github.bielxdh3.telefs

import android.content.SharedPreferences
import kotlinx.coroutines.sync.withPermit
import kotlinx.coroutines.sync.Semaphore
import android.graphics.Bitmap
import io.github.bielxdh3.telefs.upload.FakeUploadExecutor
import io.github.bielxdh3.telefs.upload.Phase
import io.github.bielxdh3.telefs.upload.UploadExecutor
import io.github.bielxdh3.telefs.upload.notice
import java.io.File
import java.time.LocalDate
import java.time.YearMonth
import java.time.format.DateTimeFormatter
import java.util.Locale
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.isActive
import kotlinx.coroutines.job
import kotlinx.coroutines.DelicateCoroutinesApi
import kotlinx.coroutines.async
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.Job
import kotlin.coroutines.ContinuationInterceptor
import kotlin.random.Random
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.telefs_android_bridge.BridgeException
import uniffi.telefs_android_bridge.Cancellation
import uniffi.telefs_android_bridge.CodeDelivery
import uniffi.telefs_android_bridge.FoundDrive
import uniffi.telefs_android_bridge.Login
import uniffi.telefs_android_bridge.LoginState
import uniffi.telefs_android_bridge.Upload as Queued
import uniffi.telefs_android_bridge.UploadState

enum class Screen { Qr, Phone, Code, Password, Drives, DrivePassword, Main }

enum class Tab { Home, Files, Gallery, Uploads, Settings }

enum class SignInError {
    PhoneEmpty, PhoneInvalid, CodeWrong, PasswordEmpty, DrivePasswordWrong,
    PasswordWrong, CodeExpired, TooMany, Failed,
}

enum class UploadStatus { Queued, Uploading, Paused, Failed, Done }

data class Account(val name: String, val phone: String)

/** What to do with a picked file whose name the folder already has. */
enum class Duplicate { Replace, KeepBoth, Skip }

/** How the last change of a drive's password ended. [OnPc]: the computer's drive, changed there. */
enum class PasswordNote { Done, Wrong, OnPc, Newer, Failed }

data class Drive(val id: Int, val name: String, val encrypted: Boolean = false)

enum class FileKind { Image, Pdf, Sheet, Video, Other }

enum class DriveNote { SearchFailed, NotReady, AddFailed, Newer }

class DriveNotReady : Exception()

/** Why the open drive was not removed or deleted. */
enum class RemoveNote { Unsent, Unreachable, Busy, InUse, Wait, Newer, Failed }

enum class FileNote { Downloaded, SaveFailed, SaveOccupied, ShareFailed, OpenFailed, KeepFailed, Copied, CopyFailed }

/** How long before the sign-in code can be asked for again, in seconds. */
const val RESEND_SECONDS = 30

/** How long the sign-in QR code lasts, in seconds. */
const val QR_SECONDS = 60

fun fileKind(name: String) = when (name.substringAfterLast('.', "").lowercase()) {
    "jpg", "jpeg", "png" -> FileKind.Image
    "pdf" -> FileKind.Pdf
    "xls", "xlsx" -> FileKind.Sheet
    "mp4" -> FileKind.Video
    else -> FileKind.Other
}

/** The pictures the app can show, which are the ones it can copy. */
fun isImage(name: String) = name.substringAfterLast('.', "").lowercase() in setOf("jpg", "jpeg", "png", "webp", "gif")

/** The three letters drawn on a document thumbnail. */
fun extensionLabel(name: String) = name.substringAfterLast('.', "").take(3).uppercase()

data class Entry(
    val id: Int,
    val name: String,
    val parent: Int?,
    val isFolder: Boolean,
    val size: Long,
    val modified: LocalDate,
    val onPhone: Boolean,
    /** A file "uploaded" in the demonstration: it is nowhere but where it was picked from. */
    val notSent: Boolean = false,
    /** When the drive's file last changed, to the millisecond. */
    val changedMs: Long = 0,
)

const val DEFAULT_CACHE_GB = 2

fun cacheBytes(gigabytes: Int) = gigabytes.toLong() shl 30

// The part size and the drawing limit of the phone profile.
private const val PART = 32L * 1024 * 1024
private const val MAX_MARKS = 40
private const val SAMPLE_SECONDS = 5
private const val MOST_OPENED = 100

/** What the app shows without another app. */
val PLAYABLE = setOf("mp4", "m4v", "mov", "webm", "mkv", "3gp", "mp3", "m4a", "aac", "ogg", "opus", "wav", "flac")
val TEXT = setOf("txt", "md", "log", "csv")
private val VIEWABLE = setOf("jpg", "jpeg", "png", "webp", "gif", "bmp", "heic", "heif", "pdf", "zip", "doc", "docx", "xlsx", "xls", "pptx", "ppt") + TEXT + PLAYABLE

/** A file in the recycle bin; [path] is where it was. */
data class Trashed(val id: Int, val path: String, val size: Long)

data class Upload(
    val id: Int,
    val name: String,
    val folder: Int?,
    val size: Long,
    val sent: Long,
    val status: UploadStatus = UploadStatus.Queued,
    val seconds: Int = 0,
    /** The drive it was queued on; null when the queue is the open drive's own. */
    val drive: Int? = null,
    /** Interrupted while being written: only the person can say whether it is sent. */
    val unverified: Boolean = false,
    /** Sent from the original, with no copy on the phone. */
    val inParts: Boolean = false,
    /** What had already been sent when [seconds] began to count. */
    val from: Long = 0,
) {
    val parts get() = ((size + PART - 1) / PART).toInt()
    val partsSent get() = if (sent >= size) parts else (sent / PART).toInt()
    val marks get() = parts.coerceIn(1, MAX_MARKS)
    val percent get() = if (size == 0L) 100 else (sent * 100 / size).toInt()

    /** Bytes a second; null until there is enough of a sample. */
    fun speed(): Long? = if (seconds < SAMPLE_SECONDS) null else (sent - from) / seconds
}

data class AppState(
    val screen: Screen = Screen.Phone,
    val error: SignInError? = null,
    val drives: List<Drive> = emptyList(),
    val drive: Drive? = null,
    val tab: Tab = Tab.Home,
    val entries: List<Entry> = emptyList(),
    val folderId: Int? = null,
    /** The copy of the open file the app is showing itself. */
    val viewer: File? = null,
    val query: String = "",
    val byName: Boolean = false,
    val offline: Boolean = false,
    val uploads: List<Upload> = emptyList(),
    val cancelId: Int? = null,
    /** Names picked to send that the folder already has, waiting for an answer. */
    val duplicates: List<String>? = null,
    /** The files and folders chosen to be moved or deleted together. */
    val selected: Set<Int> = emptySet(),
    /** The file being copied to the phone to be kept there. */
    val keeping: Int? = null,
    val passwordNote: PasswordNote? = null,
    val qrAge: Int = 0,
    /** Seconds until the sign-in code may be asked for again. */
    val resendWait: Int = 0,
    /** The code was sent again, so the screen says so. */
    val codeResent: Boolean = false,
    /** False when the sign-in code went to an e-mail, or waits for one. */
    val codeDelivery: CodeDelivery = CodeDelivery.PHONE,
    val connectionFailed: Boolean = false,
    /** The open drive's file list was saved by a newer TeleFS: nothing of it changes from here. */
    val newerDrive: Boolean = false,
    val catalogError: Boolean = false,
    val fileId: Int? = null,
    // Saving and sharing run at once: each has its own note.
    val saveNote: FileNote? = null,
    /** Why the last share or open failed. */
    val handOutNote: FileNote? = null,
    /** A copy of the file to open is being made. */
    val opening: Boolean = false,
    val deletingFolder: Boolean = false,
    val demo: Boolean = false,
    val account: Account? = null,
    val passwordHint: String? = null,
    /** The last upload cancelled here, while it can still be sent again. */
    val cancelled: Upload? = null,
    /** Drives found in the account that this phone does not have. */
    val found: List<FoundDrive> = emptyList(),
    val searching: Boolean = false,
    val askPassword: Boolean = true,
    val resumeOnAdd: Boolean = false,
    /** The folders of the phone backed up to the open drive. */
    val backupFolders: List<BackupFolder> = emptyList(),
    /** The trees of those that did not list on the last run. */
    val backupUnreadable: Set<String> = emptySet(),
    /** The PC publishes this drive without sync: nothing can be changed from here. */
    val readOnly: Boolean = false,
    /** The channel of the drive being added. */
    val adding: Long? = null,
    // So do looking for drives and adding one.
    val addNote: DriveNote? = null,
    val searchFailed: Boolean = false,
    val renameFailed: Boolean = false,
    /** The open drive is being removed or deleted. */
    val removing: Boolean = false,
    val removeNote: RemoveNote? = null,
    val askingSignOut: Boolean = false,
    /** The open drive that was left to choose another: back returns to it. */
    val switchingFrom: Drive? = null,
    /** The recycle bin, while it is on screen. */
    val trash: List<Trashed>? = null,
    /** False until the bin was read once: only then is an empty list really empty. */
    val trashRead: Boolean = false,
    val emptyingTrash: Boolean = false,
    /** The "Archived" screen, while it is on screen. */
    val archive: ArchiveView? = null,
    /** Something of the person's own holds the archive's name: nothing can be archived. */
    val archiveTaken: Boolean = false,
    val downloads: List<Download> = emptyList(),
    /** The open drive's starred files and folders, and the files opened on it. */
    val stars: List<Int> = emptyList(),
    /** The folders of the open drive kept offline, with what arrives in them later. */
    val keptFolders: List<Int> = emptyList(),
    /** The files of kept folders whose last copy to the phone failed. */
    val unkept: Set<Int> = emptySet(),
    /** The open file was tapped in the gallery: back leads there. */
    val fromGallery: Boolean = false,
    /** The player's queue, while a file plays in [viewer]. */
    val playback: Playback? = null,
    val opened: List<Pair<Int, LocalDate>> = emptyList(),
    val zip: ZipWork? = null,
    val zipNote: ZipNote? = null,
    /** Jobs cut off before their end, until dismissed. */
    val zipEnded: List<EndedJob> = emptyList(),
    /** The last proxy change could not be saved. */
    val proxyUnsaved: Boolean = false,
) {
    val folder get() = entries.find { it.id == folderId }

    /** The first of what there is to say about the open file, and about the drive list. */
    val fileNote get() = saveNote ?: handOutNote

    val driveNote get() = addNote ?: DriveNote.SearchFailed.takeIf { searchFailed }

    val file get() = entries.find { it.id == fileId }

    val qrExpired get() = qrAge >= QR_SECONDS

    /** What signing out would cancel. */
    val unfinished get() = uploads.count { it.status != UploadStatus.Done }

    /** What the sign-out question warns about: a real drive keeps its queue on the phone. */
    val lostBySigningOut get() = if (demo) unfinished else 0

    /** The upload the queue is on. A paused one is passed over, and shows only if nothing else can go. */
    val current
        get() = uploads.find { it.status == UploadStatus.Queued || it.status == UploadStatus.Uploading }
            ?: uploads.find { it.status == UploadStatus.Paused }

    /** The upload whose cancellation is waiting for a yes. */
    val cancelling get() = uploads.find { it.id == cancelId && it.status != UploadStatus.Done }

    /** A folder holding only pictures and videos, at least one of them a picture. */
    val photoGrid: Boolean
        get() {
            if (folderId == null) return false
            val inside = entries.filter { it.parent == folderId }
            val kinds = inside.map { if (it.isFolder) FileKind.Other else fileKind(it.name) }
            return FileKind.Image in kinds && kinds.all { it == FileKind.Image || it == FileKind.Video }
        }

    /** What the grid shows, newest first whatever the list is sorted by. */
    fun photoMonths(): List<Pair<YearMonth, List<Entry>>> =
        visible().sortedByDescending { it.modified }.groupBy { YearMonth.from(it.modified) }.toList()

    /** Folders first. */
    fun visible(): List<Entry> {
        val order = if (byName) {
            compareBy<Entry> { folded(it.name) }
        } else {
            compareByDescending { it.modified }
        }
        // A search looks through the whole drive; without one, the open folder is shown.
        val wanted = query.trim()
        // Deleted from a search, a file already in the recycle bin would be gone for good.
        val shown = if (wanted.isEmpty()) {
            val archiveFolder = archiveRoot(entries)?.id
            entries.filter { it.parent == folderId && it.id != archiveFolder }
        } else {
            val sought = folded(wanted)
            live().filter { sought in folded(it.name) }
        }
        return shown.sortedWith(compareByDescending<Entry> { it.isFolder }.then(order))
    }
}

class AppModel(
    private val repository: Repository = FakeRepository(),
    private val executor: UploadExecutor = FakeUploadExecutor { delay(it) },
    private val onOffline: (Boolean) -> Unit = {},
    private val scope: CoroutineScope = CoroutineScope(Dispatchers.Unconfined),
    private val io: CoroutineDispatcher = Dispatchers.Unconfined,
    /** Copying a file takes long: not on [io], where the queue would wait for it. The viewer reads on it too. */
    val copies: CoroutineDispatcher = Dispatchers.Unconfined,
    /** Saving the proxy, one save at a time: never behind the network calls that hold [io]. */
    private val proxyIo: CoroutineDispatcher = Dispatchers.Unconfined,
    /** The Telegram sign-in; null in the demonstration. */
    private val login: Login? = null,
    /** The free bytes where a picked file is copied to. */
    private val room: () -> Long = { Long.MAX_VALUE },
    private val sends: SendStore = NoSends,
    private val backups: BackupStore = NoBackups,
    private val phone: PhoneFolders = PhoneFolders { emptyList() },
    /** Whether the Wi-Fi and battery rules let a send in parts start now. */
    private val maySend: () -> Boolean = { true },
    private val marks: MarkStore = MemoryMarks(),
    /** One of [Thumbnails]. */
    private val thumbnailMode: () -> String = { Thumbnails.ON },
    private val metered: () -> Boolean = { false },
    private val kept: KeptFiles = NoKeptFiles,
    /** Removes what a download cut off by the app closing left in its document. */
    private val dropPartial: (Download) -> Unit = {},
    /** Milliseconds, to time a send. */
    private val clock: () -> Long = System::currentTimeMillis,
    private val newCancellation: () -> Cancellation = { Cancellation() },
    private val jobs: JobWatch = NoJobWatch,
    /** Milliseconds that only go forward, for the player's sleep timer. */
    private val uptime: () -> Long = { System.nanoTime() / 1_000_000 },
    private val random: Random = Random.Default,
) {
    var state = signedOut()
        private set

    val versions = VersionsModel(repository, scope, copies) {
        if (onScreen()) repository.held().takeIf { onScreen() } else null
    }
    val recovery = RecoveryModel(repository, scope, copies)

    /** The drive's file has an earlier content again. */
    fun versionRestored(version: Version) {
        if (login != null) return refreshDrive()
        val restored = state.entries.map { if (!it.isFolder && it.name == version.name) it.copy(size = version.size) else it }
        set(state.copy(entries = restored))
    }

    /** The drive whose password was just recovered, opened with the new one. */
    fun openRecovered(id: Int, password: String) {
        // Left meanwhile, it is not brought back.
        val drive = state.drive?.takeIf { it.id == id && state.screen == Screen.DrivePassword } ?: return
        if (login != null) open(drive, password) else show(drive, catalogs[drive.id] ?: repository.entries)
    }

    private fun signedOut() =
        AppState(
            demo = repository.demo,
            account = repository.account,
            passwordHint = repository.passwordHint,
            askPassword = repository.asksDrivePassword,
            resumeOnAdd = sends.resumeOnAdd,
            downloads = marks.downloads.mapIndexedNotNull(::savedDownload),
            zipEnded = jobs.ended(),
        )

    private class Sending(var saved: SavedSend) {
        var sent = 0L

        /** Null while it is stopped. */
        var cancel: Cancellation? = null

        /** The Wi-Fi or battery rule holds it back: it goes on by itself once the rule allows. */
        var held = false
    }

    /** The sends in parts, by their place in the queue: negative, apart from the executor's. */
    private val sending = sends.load().withIndex().associateTo(LinkedHashMap()) { -1 - it.index to Sending(it.value) }
    private var nextSend = -1 - sending.size

    /** The signal each paused send is stopping on. */
    private val paused = mutableMapOf<Int, Cancellation>()

    private fun sendRows() = sending.filterValues { it.saved.drive == repository.openDrive }.map { (id, send) ->
        val saved = send.saved
        val status = when {
            saved.paused -> UploadStatus.Paused
            send.cancel != null -> UploadStatus.Uploading
            send.held -> UploadStatus.Queued
            else -> UploadStatus.Failed
        }
        Upload(id, saved.name, saved.parent, saved.size, send.sent, status, inParts = true)
    }

    private fun showSends() {
        if (state.screen != Screen.Main) return
        val uploads = state.uploads.filter { it.id >= 0 } + sendRows()
        set(state.copy(uploads = uploads, cancelId = state.cancelId?.takeIf { id -> uploads.any { it.id == id } }))
    }

    // Another model of this app writes the same list: only this one send is changed in it.
    private fun SavedSend.isSame(other: SavedSend) =
        drive == other.drive && parent == other.parent && name == other.name && source == other.source

    private fun keepSend(saved: SavedSend) {
        val all = sends.load()
        val there = all.any { it.isSame(saved) }
        sends.save(if (there) all.map { if (it.isSame(saved)) saved else it } else all + saved)
    }

    private fun dropSend(saved: SavedSend) = sends.save(sends.load().filterNot { it.isSame(saved) })

    /** Takes in what another model did to the saved list: added, finished or stopped. */
    fun reloadSends() {
        val stored = sends.load()
        sending.values.removeAll { send -> send.cancel == null && stored.none { it.isSame(send.saved) } }
        for (saved in stored) {
            val send = sending.values.find { it.saved.isSame(saved) }
            if (send == null) sending[nextSend--] = Sending(saved) else if (send.cancel == null) send.saved = saved
        }
        showSends()
    }

    private fun send(id: Int, into: Destination, on: Repository = repository.held(), open: () -> Int) {
        val send = sending[id] ?: return
        if (send.cancel != null || send.saved.drive == leaving) return
        if (send.saved.stopped) {
            send.saved = send.saved.copy(stopped = false)
            keepSend(send.saved)
        }
        send.held = !maySend()
        if (send.held) return showSends()
        val cancel = newCancellation()
        send.cancel = cancel
        showSends()
        scope.launch {
            val done = attempt {
                into.send(send.saved.parent, send.saved.name, open(), cancel) { sent ->
                    scope.launch {
                        send.sent = sent
                        showSends()
                    }
                }
            }
            send.cancel = null
            cancel.close()
            // Asked to stop, by the person or by a rule: that is not an error.
            val asked = paused.remove(id) === cancel
            // Cancelled ones are gone from the list already.
            if (done.isFailure && !asked && !send.held && id in sending) {
                send.saved = send.saved.copy(stopped = true)
                keepSend(send.saved)
            }
            if (done.isSuccess && sending.remove(id) != null) {
                dropSend(send.saved)
                attempt { sentByBackup(send.saved, on) }
                val old = send.saved.replaces
                // On another drive by now, both stay.
                if (old != null && repository.openDrive == send.saved.drive) {
                    attempt { swap(repository.held(), old, send.saved.parent, send.saved.name) }
                }
                change()
            }
            // Resumed while it was still stopping; with another drive open it waits for its own.
            val again = sending[id]?.saved
            if (done.isFailure && asked && again?.paused == false && again.drive == repository.openDrive) {
                resumeSend(id)
            }
            showSends()
        }
    }

    private val main get() = scope.coroutineContext[ContinuationInterceptor] ?: Dispatchers.Unconfined

    /** The list of sends and the screen belong to the main dispatcher; files are copied off it. */
    private suspend fun sendInParts(
        saved: SavedSend,
        into: Destination,
        on: Repository = repository.held(),
        open: () -> Int,
    ) = withContext(main) {
        val id = nextSend--
        sending[id] = Sending(saved)
        keepSend(saved)
        send(id, into, on, open)
    }

    private fun toggleSend(id: Int) {
        val send = sending[id] ?: return
        if (send.saved.paused) {
            resumeSend(id)
        } else {
            send.saved = send.saved.copy(paused = true)
            keepSend(send.saved)
            send.cancel?.let {
                paused[id] = it
                it.pause()
            }
            showSends()
        }
    }

    private fun resumeSend(id: Int) {
        val send = sending[id] ?: return
        send.saved = send.saved.copy(paused = false)
        keepSend(send.saved)
        val source = send.saved.source
        // Still stopping: it starts again once it has. With another drive open it waits for its own.
        if (send.cancel == null && repository.openDrive == send.saved.drive) {
            send(id, repository.destination()) { sends.open(source) }
        } else {
            showSends()
        }
    }

    /** The rules can stop allowing in the middle of a send: it stops where it is, keeping what went. */
    private fun holdSends() {
        if (maySend()) return
        for ((id, send) in sending) {
            val cancel = send.cancel ?: continue
            if (send.held || send.saved.paused) continue
            send.held = true
            paused[id] = cancel
            cancel.pause()
        }
    }

    /** What the end of the process cut off goes on by itself, under the same rules as a new send. */
    private fun resumeInterrupted() {
        if (state.offline || !maySend()) return
        sending.filterValues {
            it.cancel == null && !it.saved.paused && !it.saved.stopped && it.saved.drive == repository.openDrive
        }.keys.toList().forEach(::resumeSend)
    }

    /** The person asked for adding files to resume what they had paused. */
    private fun resumePaused() {
        if (!sends.resumeOnAdd) return
        sending.filterValues { it.saved.paused && it.saved.drive == repository.openDrive }.keys.toList()
            .forEach(::resumeSend)
        // In one call: one at a time, each reads the whole queue again.
        queue(
            {
                val any = executor.uploads()
                    .any { it.state == UploadState.PAUSED || it.state == UploadState.PAUSING }
                if (any) executor.resumeAll()
                any
            },
        ) { onUploadAction(false) }
    }

    /** Cancelled while running, the bridge removes what was sent; stopped, it is asked to. */
    private fun cancelSend(id: Int) {
        // What was sent is removed from the open drive: it has to be the send's own.
        if (sending[id]?.let { it.cancel == null && it.saved.drive != repository.openDrive } == true) return reclaim()
        val send = sending.remove(id) ?: return
        dropSend(send.saved)
        val running = send.cancel
        if (running != null) {
            running.cancel()
        } else {
            scope.launch { attempt { repository.discard(send.saved.parent, send.saved.name) } }
        }
        showSends()
    }

    private var backingUp = false

    /** Changes and reads of the drive still under way. */
    private var refreshing = 0

    /** The key of the drive on screen, whichever one is open. */
    private fun screenDrive() = state.drive?.let(repository::driveKey) ?: repository.openDrive

    /** Sends what is new in the folders chosen for the open drive. Nothing chosen, nothing read. */
    private fun showBackups() {
        val folders = backups.folders.filter { it.drive == screenDrive() }
        set(state.copy(backupFolders = folders))
    }

    /** Backs [tree] up to the open drive, under a folder name no other one has there. */
    fun addBackupFolder(tree: String, name: String) {
        val drive = screenDrive() ?: return
        val there = backups.folders.filter { it.drive == drive }
        // Picked again to give access back: nothing to add, but it can be read now.
        if (there.any { it.tree == tree }) return backUp()
        val free = freeName(name, there.map { nameKey(it.name) }.toSet())
        backups.folders = backups.folders + BackupFolder(drive, tree, free)
        showBackups()
        backUp()
    }

    /** Chooses whether [tree] is moved to the drive or only copied. */
    fun moveBackupFolder(tree: String, move: Boolean) {
        val drive = screenDrive() ?: return
        backups.folders = backups.folders.map {
            if (it.drive == drive && it.tree == tree) it.copy(move = move) else it
        }
        showBackups()
        if (move) backUp()
    }

    /** Only stops looking at it: nothing on the drive or the phone is touched. */
    fun removeBackupFolder(tree: String) {
        val drive = screenDrive() ?: return
        backups.folders = backups.folders.filterNot { it.drive == drive && it.tree == tree }
        showBackups()
    }

    fun backUp() {
        if (state.screen != Screen.Main || state.readOnly || state.removing || login == null || backingUp || !onScreen()) return
        val drive = repository.openDrive ?: return
        if (backups.folders.none { it.drive == drive }) return
        backingUp = true
        val mine = session0
        scope.launch {
            try {
                var queued = 0
                val seen = mutableSetOf<BackupFolder>()
                // Signed out or on another drive: what is listed now is not these folders'.
                while (session0 === mine && repository.openDrive == drive) {
                    // Read again each time: one may have been added or removed meanwhile.
                    val folder = backups.folders.firstOrNull { it.drive == drive && it !in seen } ?: break
                    seen += folder
                    val backup = Backup(phone, backups)
                    // Made here, while the drive checked above is still the open one.
                    val target = backupDrive(drive, folder.tree)
                    val done = attempt {
                        backup.run(folder, target, wanted = {
                            folder in backups.folders && repository.openDrive == drive
                        })
                    }
                    if (session0 === mine) {
                        val before = state.backupUnreadable
                        val now = if (backup.unreadable) before + folder.tree else before - folder.tree
                        set(state.copy(backupUnreadable = now))
                    }
                    queued += done.getOrDefault(0)
                }
                if (queued > 0 && session0 === mine) {
                    change()
                    queue()
                    onUploadAction(true)
                }
            } finally {
                backingUp = false
            }
        }
    }

    /** Backs up every drive that can be opened with nobody to ask; [send] empties the open drive's queue. */
    suspend fun backUpUnattended(send: suspend () -> Unit) {
        // Screens in use stay on the drive the person is on.
        if (state.screen == Screen.Main) {
            // What a PC changed comes in, for the folders kept offline.
            refreshDrive()
            settle()
            return backUpAndSend(send)
        }
        if (state.screen != Screen.Phone) return
        start()
        settle()
        if (state.screen == Screen.Phone) return
        for (drive in state.drives) {
            val key = repository.driveKey(drive) ?: continue
            if (backups.folders.none { it.drive == key } && marks.folders.none { it.startsWith("$key/") }) continue
            // Its password is not kept: it waits for the person.
            if (drive.encrypted && !repository.opensAlone(drive)) continue
            openDrive(drive.id)
            settle()
            if (repository.openDrive == key) backUpAndSend(send)
        }
    }

    private suspend fun backUpAndSend(send: suspend () -> Unit) {
        backUp()
        settle()
        send()
        // A "move" folder deletes only what the drive has confirmed: look again after sending.
        backUp()
        settle()
    }

    private suspend fun settle() {
        while (busy) delay(200)
    }

    /** Something here is at work on the open drive. */
    val busy get() = asking || backingUp || unzip.running || state.keeping != null || sending.values.any { it.cancel != null } || refreshing > 0 || zipping != null

    /**
     * Whether the drive open now is the one on the screen. A background run may have opened another:
     * ids and names are each drive's own, so nothing is read or changed by them until it is taken back.
     */
    private fun onScreen(): Boolean {
        val key = state.drive?.let(repository::driveKey) ?: return true
        return repository.openDrive == key
    }

    /** False when the screen's drive could not be taken back: nothing is written then. */
    private suspend fun takenBack(): Boolean {
        if (!onScreen()) reclaim()
        while (asking) delay(50)
        return onScreen()
    }

    /** Opens the drive on the screen again when another one was opened behind it. */
    fun reclaim() {
        val drive = state.drive ?: return
        if (state.screen != Screen.Main || login == null || asking) return
        val key = repository.driveKey(drive) ?: return
        // Also with the drive still open: an opening on its way must not take it afterwards.
        if (repository.claim() == key) return
        fun askPassword() = set(state.copy(screen = Screen.DrivePassword, drive = drive, error = null))
        // Its password is not kept: only the person can open it again.
        if (drive.encrypted && !repository.opensAlone(drive)) return askPassword()
        asking = true
        val mine = session0
        scope.launch {
            val done = attempt { repository.open(drive, null) }
            asking = false
            if (session0 !== mine) return@launch
            val failure = done.exceptionOrNull()
            when {
                failure == null -> {
                    showSends()
                    showBackups()
                    change()
                    backUp()
                }
                (failure as? BridgeException.Failed)?.code == "bad_password" -> askPassword()
                // Out of reach: the list's error offers to try again.
                else -> set(state.copy(catalogError = true))
            }
        }
    }

    val unzip = Unzipper()

    /** The drive file [id], to list what is in it. Reaches Telegram: not for the main thread. */
    fun archive(id: Int): Archive = repository.held().archive(id)

    /** Extracts [chosen] entries of the ZIP [file], or all, into a new folder beside it. */
    fun extract(file: Entry, chosen: Set<Int>? = null, open: ((Repository) -> Archive)? = null) {
        if (state.screen != Screen.Main || state.demo || state.readOnly || unzip.running) return
        if (!onScreen()) return refuse()
        // Held: switching drives meanwhile does not send the rest to another one.
        val held = repository.held()
        val mine = session0
        val job = beginJob(
            JobKind.Extract,
            { file.name },
            { unzip.state?.let { percent(it.done, it.total) } ?: 0 },
            unzip::stop,
        ) ?: return
        val extraction = unzip.start(file.name)
        scope.launch {
            try {
                attempt { unzip.run(extraction, { open?.invoke(held) ?: held.archive(file.id) }, held, file.parent, chosen, room) }
                if (session0 !== mine) return@launch
                change()
                queue()
                onUploadAction(true)
            } finally {
                // Last, so that the service is still there when the upload of what came out starts.
                endJob(job, JobEnd.Closed.takeUnless { scope.isActive })
            }
        }
    }

    /** This model is going away: what it is sending stops where it is, to go on another time. */
    fun halt() {
        unzip.stop()
        for (send in sending.values) send.cancel?.pause()
    }

    /** Sends the phone's folder [tree] into the open folder, as "name". Nothing there is replaced. */
    fun sendFolder(tree: String, name: String) {
        if (state.screen != Screen.Main || state.readOnly || login == null) return
        val drive = screenDrive() ?: return
        val into = state.folderId
        val mine = session0
        select(Tab.Uploads)
        writes send@{
            // The system's picker answers before the app is shown again.
            val back = takenBack()
            if (session0 !== mine) return@send
            if (!back) return@send setCatalogError(true)
            val target = backupDrive(drive)
            val sent = attempt {
                // No record kept: what the drive already has, by name and size, is not sent again.
                val walk = Backup(phone, NoBackups)
                walk.run(BackupFolder(drive, tree, name), target, into, root = null, wanted = {
                    session0 === mine && repository.openDrive == drive
                })
                if (walk.failed > 0) throw java.io.IOException("Some files did not go")
            }
            if (session0 !== mine) return@send
            change { sent.getOrThrow() }
            queue()
            onUploadAction(true)
        }
    }

    /** The ZIP being made in the drive: one at a time. */
    private var zipping: Zipping? = null

    private class Zipping(val job: Job, val cancel: Cancellation)

    /** What a ZIP is to be made of, fixed when it is asked for. */
    private class ZipPlan(val name: String, val items: List<ZipItem>, val verify: () -> Unit)

    /** The [ids] of the open drive [from], and what proves at the end that none changed meanwhile. */
    private fun drivePlan(from: Repository, ids: Set<Int>, around: String, cancel: Cancellation): ZipPlan {
        val entries = from.entries
        val read = mutableListOf<Entry>()
        val items = driveZip(entries, ids) { file ->
            read += file
            from.contents(file, cancel)
        }
        if (items.isEmpty()) throw java.io.IOException("Nothing to zip")
        // One is named after itself, several after the folder they are in, or the drive.
        val one = entries.filter { it.id in ids }.singleOrNull()
        val stem = one?.let { if (it.isFolder) it.name else it.name.substringBeforeLast('.').ifEmpty { it.name } }
            ?: around
        return ZipPlan("$stem.zip", items) {
            val now = from.entries.associateBy { it.id }
            for ((file, item) in read.zip(items.filter { it.open != null })) {
                val there = now[file.id]
                if (there == null || there.size != file.size || there.changedMs != file.changedMs) throw ZipFailed(item.path)
            }
        }
    }

    /** The phone's folder [tree]; listed again at the end, to find what changed meanwhile. */
    private fun phonePlan(tree: String, name: String): ZipPlan {
        val (files, folders) = phone.everything(tree)
        val sources = mutableListOf<String>()
        val items = phoneZip(name, files, folders) { source ->
            sources += source
            phone.open(source)
        }
        return ZipPlan("$name.zip", items) {
            val now = phone.everything(tree).first.associate { it.source to it.stamp }
            val before = files.associate { it.source to it.stamp }
            for ((source, item) in sources.zip(items.filter { it.open != null })) {
                if (now[source] != before[source]) throw ZipFailed(item.path)
            }
        }
    }

    /** Puts the ZIP [plan] describes into [parent] of the open drive, or beside what [ids] name. */
    private fun zipIntoDrive(parent: () -> Int?, plan: (Repository, Cancellation) -> ZipPlan) {
        if (state.screen != Screen.Main || state.readOnly || state.demo || zipping != null) return
        val mine = session0
        val drive = state.drive
        val cancel = newCancellation()
        fun here() = session0 === mine
        val ticket = beginJob(
            JobKind.Make,
            { state.zip?.name.orEmpty() },
            { state.zip?.let { percent(it.done, it.total) } ?: 0 },
            ::cancelZip,
        ) ?: return
        set(state.copy(zip = ZipWork("", 0, 0), zipNote = null))
        val job = scope.launch(start = CoroutineStart.LAZY) {
            var note: ZipNote? = null
            var made = false
            try {
                if (!takenBack()) return@launch setCatalogError(true)
                // Held: another drive opened meanwhile gets nothing of this one, and gives nothing.
                val held = repository.held()
                val into = parent()
                fun why(failure: Throwable) = ZipNote((failure as? ZipFailed)?.path.orEmpty())
                val (planned, name) = attempt {
                    val planned = plan(held, cancel)
                    val taken = held.entries.filter { it.parent == into }.map { nameKey(it.name) }.toSet()
                    planned to freeName(driveName(planned.name), taken)
                }.getOrElse {
                    note = why(it)
                    return@launch
                }
                val missing = zipEstimate(planned.items) - room()
                if (missing > 0) {
                    note = ZipNote(missing = missing)
                    return@launch
                }
                val total = planned.items.sumOf { it.size }
                if (here()) set(state.copy(zip = ZipWork(name, 0, total)))
                ticket.named(name)
                var percent = 0L
                fun report(done: Long) {
                    val now = if (total == 0L) 100 else done * 100 / total
                    if (now == percent) return
                    percent = now
                    scope.launch { if (here() && state.zip != null) set(state.copy(zip = ZipWork(name, done, total))) }
                }
                val sent = attempt {
                    val job = currentCoroutineContext().job
                    ZipStream(planned.items, { job.isActive }, ::report, planned.verify).use {
                        held.destination().add(into, name, it)
                    }
                    made = true
                }
                note = sent.exceptionOrNull()?.let(::why)
            } finally {
                zipping = null
                cancel.close()
                if (here()) {
                    set(state.copy(zip = null, zipNote = note.takeIf { state.drive == drive }))
                    if (made) {
                        change()
                        queue()
                        onUploadAction(true)
                    }
                }
                endJob(ticket, JobEnd.Closed.takeUnless { scope.isActive })
            }
        }
        zipping = Zipping(job, cancel)
        job.start()
    }

    /** What a ZIP of several is named after: read on the main thread, before the listing. */
    private val zipAround get() = state.folder?.name ?: state.drive?.name.orEmpty()

    /** The [ids] as one ZIP in the drive, beside them. */
    fun makeZip(ids: Set<Int>) {
        val one = state.entries.filter { it.id in ids }.singleOrNull()
        val parent = if (one != null) one.parent else state.folderId
        val around = zipAround
        set(state.copy(selected = emptySet()))
        zipIntoDrive({ parent }) { from, cancel -> drivePlan(from, ids, around, cancel) }
    }

    /** The phone's folder [tree] as one file "name.zip" in the open folder. */
    fun zipFolder(tree: String, name: String) {
        val into = state.folderId
        select(Tab.Uploads)
        zipIntoDrive({ into }) { _, _ -> phonePlan(tree, name) }
    }

    fun cancelZip() {
        val running = zipping ?: return
        running.job.cancel()
        running.cancel.cancel()
    }

    fun dismissZipNote() = set(state.copy(zipNote = null))

    /** A ZIP job began: where Android asks before showing its notification. */
    var onZipJob: () -> Unit = {}

    private fun beginJob(kind: JobKind, name: () -> String, percent: () -> Int, cancel: () -> Unit): JobTicket? {
        val ticket = jobs.begin(kind, name, percent, cancel)
        if (ticket == null) showEnded() else onZipJob()
        return ticket
    }

    /** [how]: why it was cut off, when the job itself knows. */
    private fun endJob(ticket: JobTicket, how: JobEnd? = null) {
        ticket.end(how)
        showEnded()
    }

    private fun showEnded() = set(state.copy(zipEnded = jobs.ended()))

    fun dismissZipEnded() {
        jobs.dismiss()
        showEnded()
    }

    /** A tap on the notification of a job, [kind] of [JobKind]. */
    fun showJob(kind: String) {
        if (state.screen != Screen.Main) return
        select(if (kind == JobKind.Download.name) Tab.Uploads else Tab.Files)
    }

    private fun percent(done: Long, total: Long) = if (total <= 0) 0 else (done * 100 / total).toInt().coerceIn(0, 100)

    /** Asks the system where to save a ZIP of this name. */
    var onSaveZip: (String) -> Unit = {}

    private class ZipDownload(val plan: ZipPlan, val cancel: Cancellation)

    /** The ZIP the system is choosing a place for. */
    private var asked: ZipDownload? = null

    fun askZipDownload(ids: Set<Int>) {
        if (state.screen != Screen.Main || state.demo) return
        if (!onScreen()) return refuse()
        val around = zipAround
        set(state.copy(selected = emptySet(), zipNote = null))
        val mine = session0
        val cancel = newCancellation()
        scope.launch {
            val planned = attempt { drivePlan(repository.held(), ids, around, cancel) }.getOrNull()
            if (session0 !== mine) return@launch
            if (planned == null) return@launch set(state.copy(zipNote = ZipNote("")))
            asked = ZipDownload(planned, cancel)
            onSaveZip(planned.name)
        }
    }

    /** False when the app was closed behind the system's picker and the request is gone. */
    val zipAsked get() = asked != null

    /** Writes the ZIP asked for into [document]; [save] leaves nothing behind when it throws. */
    fun zipTo(document: String, save: suspend (suspend (java.io.OutputStream) -> Unit) -> Unit) {
        val download = asked ?: return
        asked = null
        val mine = session0
        val total = zipEstimate(download.plan.items)
        val key = nextDownload
        fun done() = state.downloads.find { it.key == key }?.done ?: 0
        val ticket = beginJob(JobKind.Download, { download.plan.name }, { percent(done(), total) }) { cancelDownload(key) }
        val write: suspend (java.io.OutputStream) -> Unit = { out ->
                val control = currentCoroutineContext()[SaveControl]
                try {
                    // Already off the main thread, as every save is.
                    val job = currentCoroutineContext().job
                    ZipStream(download.plan.items, { job.isActive }, verify = download.plan.verify).use { zip ->
                        val piece = ByteArray(1 shl 16)
                        while (true) {
                            val read = zip.read(piece)
                            if (read < 0) break
                            out.write(piece, 0, read)
                            control?.step(zip.done)
                        }
                    }
                } catch (failure: ZipFailed) {
                    scope.launch { if (session0 === mine) set(state.copy(zipNote = ZipNote(failure.path))) }
                    throw failure
                } finally {
                    download.cancel.close()
                }
        }
        // Not allowed to run: the empty document goes, as for any save that fails.
        val refused: suspend (java.io.OutputStream) -> Unit = { throw java.io.IOException("Not allowed") }
        val saved = saving(-1, document, download.plan.name to total) { save(if (ticket == null) refused else write) }
        // Told on the screen's thread, not the copy's, and also for one cancelled before it began.
        if (ticket != null) saved.invokeOnCompletion { endJob(ticket, JobEnd.Closed.takeUnless { scope.isActive }) }
    }

    /** A large file of a backup is on the drive now: with its proof kept, a move can delete it. */
    private fun sentByBackup(sent: SavedSend, on: Repository) {
        val path = sent.path ?: return
        // Another drive may be the open one by now.
        if (on.openDrive != sent.drive) return
        val folder = backups.folders.find { it.drive == sent.drive && it.tree == sent.tree } ?: return
        // A newer version was queued meanwhile: this send says nothing about it.
        if (backups.sent(folder, path) != sent.stamp) return
        val hash = sent.hash?.takeIf { it.isNotEmpty() } ?: return
        val node = on.entries.find { it.parent == sent.parent && !it.isFolder && it.name == sent.name } ?: return
        backups.mark(folder, nodeKey(path), proof(node, hash))
    }

    /** With [tree], the folder of the phone that is being backed up through this. */
    private fun backupDrive(drive: String, tree: String? = null) = object : BackupDrive {
        // Held: what is opened meanwhile does not get this drive's files or folders.
        private val held = repository.held()
        private val into = held.destination()

        override val entries get() = held.entries

        override fun createFolder(parent: Int?, name: String) = held.createFolder(parent, name)

        override fun upToDate() = repository.openDrive == drive && repository.upToDate()

        override suspend fun add(parent: Int?, name: String, file: PhoneFile) {
            // As for picked files: whole while that leaves as much room again, otherwise in parts.
            if (file.size <= room() / 2) return phone.open(file.source).use { into.add(parent, name, it) }
            if (!maySend()) throw java.io.IOException("Held until the phone may send")
            val path = tree?.let { file.path }
            val saved = SavedSend(
                drive, parent, name, file.size, file.source,
                tree = tree, path = path, stamp = file.stamp, hash = file.hash,
            )
            sendInParts(saved, into, held) { sends.open(file.source) }
        }
    }

    var onChange: (AppState) -> Unit = {}

    /** The screen changed the queue, so the service has to look again. True: a file was added. */
    var onUploadAction: (Boolean) -> Unit = {}

    private var nextId = 1000

    /** The demo's drives as they were left, for as long as this account is signed in. */
    private val catalogs = mutableMapOf<Int, List<Entry>>()

    /** The finished uploads already put in [AppState.entries]. */
    private val listed = mutableSetOf<Int>()

    /** Where a recreated process was on a drive that has not been opened again yet. */
    private var place: List<String>? = null

    /**
     * What to keep for a recreated process, null signed out: the screen, then on a drive its id,
     * folder, open file, tab, search and sort order. Never a code or a password.
     */
    val session: ArrayList<String>?
        get() = when (state.screen) {
            Screen.Phone -> null
            Screen.Code -> arrayListOf(state.screen.name, state.codeDelivery.name)
            Screen.Qr, Screen.Password, Screen.Drives -> arrayListOf(state.screen.name)
            Screen.DrivePassword -> ArrayList(place ?: listOf(Screen.Main.name, "${state.drive?.id}"))
            Screen.Main -> arrayListOf(
                Screen.Main.name,
                "${state.drive?.id}",
                "${state.folderId}",
                "${state.fileId}",
                state.tab.name,
                // What was searched for on an encrypted drive does not leave it.
                if (state.drive?.encrypted == true) "" else state.query,
                state.byName.toString(),
            )
        }

    /** Back where [session] was taken. An encrypted drive asks for its password first. */
    fun restore(session: List<String>?) {
        val screen = Screen.valueOf(session?.firstOrNull() ?: return)
        if (screen == Screen.Code) {
            val delivery = CodeDelivery.entries.find { it.name == session.getOrNull(1) }
            set(state.copy(codeDelivery = delivery ?: CodeDelivery.PHONE))
        }
        if (screen != Screen.Drives && screen != Screen.DrivePassword && screen != Screen.Main) return show(screen)
        signedIn()
        if (screen != Screen.Main) return
        place = session
        openDrive(session[1].toInt())
    }

    private fun set(wanted: AppState) {
        var next = wanted
        // Leaving the player ends its queue, and the file still being fetched for it is not shown.
        if (next.viewer == null && next.playback != null) {
            preparing = null
            next = next.copy(playback = null)
        }
        // The spinner is the open file's own: another file's copy does not show on it.
        val new = next.copy(opening = preparing?.let { it.view && it.file == next.fileId } == true)
        // A copy only the player read goes once the player is past it, or a long queue fills the phone.
        val played = state.viewer?.takeIf { state.playback != null && it != next.viewer && it != lent }
        if (played != null) {
            played.delete()
            played.parentFile?.delete()
        }
        // Progress is not written, so this changes only when the list or a status does.
        // shortcut: the last 50; Android caps the lasting permissions an app holds.
        val listedDownloads = new.downloads.takeLast(50).map(::savedLine)
        if (listedDownloads != state.downloads.takeLast(50).map(::savedLine)) marks.downloads = listedDownloads
        state = new
        if (repository.demo && new.screen == Screen.Main) new.drive?.let { catalogs[it.id] = new.entries }
        onChange(new)
        // A share that came before a drive was on screen.
        if (new.screen == Screen.Main) takeIncoming()
    }

    private fun show(screen: Screen) = set(state.copy(screen = screen, error = null, qrAge = 0, resendWait = 0, codeResent = false))

    private fun fail(error: SignInError) = set(state.copy(error = error))

    /** A field changed, so what was said about its old value no longer applies. */
    fun editing() {
        if (state.error != null) set(state.copy(error = null))
    }

    fun usePhone() = show(Screen.Phone)

    fun useQr() = show(Screen.Qr)

    fun qrScanned() {
        if (!state.qrExpired) signedIn()
    }

    fun newQr() = set(state.copy(qrAge = 0))

    fun retryConnection() {
        if (state.offline) return
        set(state.copy(connectionFailed = false))
        if (state.screen == Screen.Phone) start()
    }

    /** A sign-in step is out: a second tap must not send another. */
    private var asking = false

    private fun <T> telegram(
        call: suspend (Login, Cancellation) -> T,
        unreachable: () -> Unit = { set(state.copy(connectionFailed = true)) },
        then: (T) -> Unit,
    ) {
        val login = login ?: return
        if (asking || state.offline) return
        asking = true
        val mine = session0
        val from = state.screen
        scope.launch {
            val result = attempt { newCancellation().use { call(login, it) } }
            asking = false
            if (session0 !== mine) return@launch
            result.fold(then) { failure ->
                // The person moved on: what was wrong there is not wrong here.
                if (state.screen != from) return@fold
                when ((failure as? BridgeException.Failed)?.code) {
                    "network_timeout", "network_transient" -> unreachable()
                    "invalid_phone" -> fail(SignInError.PhoneInvalid)
                    "code_invalid" -> fail(SignInError.CodeWrong)
                    // Nothing is left to type it into: only the number can ask for another.
                    "code_expired" -> {
                        show(Screen.Phone)
                        fail(SignInError.CodeExpired)
                    }
                    "password_invalid" -> fail(SignInError.PasswordWrong)
                    "flood_wait", "too_many_requests" -> fail(SignInError.TooMany)
                    else -> fail(SignInError.Failed)
                }
            }
        }
    }

    private fun reached(answer: LoginState) {
        when (answer) {
            LoginState.LoggedIn -> signedIn()
            is LoginState.PasswordRequired ->
                set(state.copy(screen = Screen.Password, error = null, passwordHint = answer.hint))
            else -> Unit
        }
    }

    /** A new process: the stored session may still sign in. */
    fun start() {
        if (state.offline) return openLocal()
        telegram({ login, cancel -> login.check(cancel) }, unreachable = ::openLocal, then = ::reached)
    }

    /**
     * Without a network, a phone that was signed in still shows its drives, and on them what is kept
     * here. Signing out and signing in anew both empty that list.
     */
    private fun openLocal() {
        if (login == null || state.screen != Screen.Phone) return
        val drives = repository.drives
        if (drives.isEmpty()) {
            set(state.copy(connectionFailed = true))
        } else {
            set(state.copy(screen = Screen.Drives, drives = drives, connectionFailed = false, error = null))
        }
    }

    /** [phone] is what was typed, after the country's [prefix]. */
    fun sendCode(phone: String, prefix: String = "") {
        // As on the PC: "+" or "00" mark a number that brings its own country code.
        val typed = phone.trim()
        val own = typed.startsWith("+") || typed.startsWith("00")
        val number = typed.filter(Char::isDigit).let { if (typed.startsWith("00")) it.drop(2) else it }
        val digits = number.length
        when {
            phone.isBlank() -> fail(SignInError.PhoneEmpty)
            digits !in 8..15 -> fail(SignInError.PhoneInvalid)
            login == null -> show(Screen.Code)
            // A tap that sends nothing must remove nothing.
            asking || state.offline -> Unit
            else -> {
                // A sign-in from nothing, also after Telegram ended the old session by itself.
                dropAccountCopies()
                set(state.copy(downloads = emptyList()))
                telegram({ login, cancel ->
                    repository.forget()
                    login.requestCode((if (own) "+" else prefix) + number, cancel)
                }) { delivery ->
                    set(state.copy(codeDelivery = delivery))
                    show(Screen.Code)
                }
            }
        }
    }

    /** Telegram picks the next way it has: another message, a text or a call. */
    fun resendCode() {
        if (state.resendWait > 0 || state.offline) return
        // The demonstration has nothing to send, and still answers the tap.
        if (login == null) return set(state.copy(resendWait = RESEND_SECONDS, codeResent = true, error = null))
        if (asking) return
        // Waiting from the tap, so a second one cannot go out while this one is.
        set(state.copy(resendWait = RESEND_SECONDS, codeResent = false))
        telegram({ login, cancel -> login.resendCode(cancel) }) { delivery ->
            set(state.copy(codeDelivery = delivery, codeResent = true, error = null))
        }
    }

    fun submitCode(code: String) = when {
        login != null -> telegram({ login, cancel -> login.submitCode(code, cancel) }, then = ::reached)
        code == FakeRepository.CODE -> show(Screen.Password)
        else -> fail(SignInError.CodeWrong)
    }

    fun submitPassword(password: String) = when {
        password.isEmpty() -> fail(SignInError.PasswordEmpty)
        login == null -> signedIn()
        else -> telegram({ login, cancel -> login.submitPassword(password, cancel) }) { signedIn() }
    }

    private fun signedIn() {
        set(
            if (state.offline) {
                state.copy(connectionFailed = true, error = null)
            } else {
                state.copy(screen = Screen.Drives, error = null, drives = repository.drives)
            },
        )
        discover()
        showAccount()
    }

    /** Shown in the settings; without an answer the row is left out. */
    private fun showAccount() {
        val login = login ?: return
        if (state.offline) return
        val mine = session0
        scope.launch {
            val info = attempt { newCancellation().use { login.account(it) } }.getOrNull() ?: return@launch
            if (session0 !== mine) return@launch
            val digits = info.phone
            val shown = if (digits.length > 8) digits.take(4) + "••••" + digits.takeLast(4) else digits
            set(state.copy(account = Account(info.name, "+$shown")))
        }
    }

    /** The search whose answer is wanted, and the session an addition belongs to. */
    private var search: Any? = null
    private var session0 = Any()

    /** The addition that may still open its drive: leaving the list gives that up. */
    private var opening: Any? = null

    /** Looks in the account for drives this phone does not have. Read-only. */
    fun discover() {
        if (state.screen != Screen.Drives || state.offline || state.searching) return
        val mine = Any()
        search = mine
        set(state.copy(searching = true, searchFailed = false))
        scope.launch {
            val result = attempt { repository.discover() }
            if (search !== mine) return@launch
            val found = result.getOrDefault(emptyList()).filterNot { it.added }
            set(state.copy(searching = false, found = found, searchFailed = result.isFailure))
        }
    }

    /** Puts a found drive on this phone and opens it, unless its screen was left meanwhile. */
    fun adopt(channelId: Long) {
        if (state.screen != Screen.Drives || state.offline || state.adding != null) return
        if (state.found.none { it.channelId == channelId && it.supported }) return
        val mine = session0
        val wanted = Any()
        opening = wanted
        set(state.copy(adding = channelId, addNote = null))
        scope.launch {
            val result = attempt { repository.adopt(channelId) }
            if (session0 !== mine) return@launch
            result.fold(
                { drive ->
                    // A search still out was asked before this drive was here.
                    search = null
                    set(
                        state.copy(
                            adding = null,
                            searching = false,
                            drives = state.drives.filterNot { it.id == drive.id } + drive,
                            found = state.found.filterNot { it.channelId == channelId },
                        ),
                    )
                    if (state.screen == Screen.Drives && opening === wanted) openDrive(drive.id)
                },
                {
                    val note = when {
                        it is DriveNotReady -> DriveNote.NotReady
                        savedByNewer(it) -> DriveNote.Newer
                        else -> DriveNote.AddFailed
                    }
                    set(state.copy(adding = null, addNote = note))
                },
            )
        }
    }

    fun createDrive(name: String = NEW_DRIVE_NAME, password: String = "", hint: String = "") {
        val wanted = name.trim()
        if (wanted.isEmpty()) return
        if (login == null) return set(state.copy(drives = state.drives + Drive(nextId++, wanted)))
        if (state.screen != Screen.Drives || state.offline || state.adding != null) return
        // The button stays while the channel is made; a second tap must not make a second drive.
        if (asking) return
        asking = true
        val mine = session0
        set(state.copy(addNote = null))
        scope.launch {
            var made: Drive? = null
            val result = attempt {
                val drive = repository.create(wanted).also { made = it }
                if (password.isEmpty()) return@attempt drive
                repository.encryptDrive(drive.id, password)
                keepHint(drive.id, password, hint)
                drive.copy(encrypted = true)
            }
            asking = false
            if (session0 !== mine) return@launch
            // Made but not locked: it stays listed, and the settings can still give it a password.
            if (result.isFailure) made?.let { set(state.copy(drives = state.drives + it)) }
            result.fold(
                { drive ->
                    set(state.copy(drives = state.drives + drive))
                    if (state.screen == Screen.Drives) openDrive(drive.id)
                },
                { set(state.copy(addNote = DriveNote.AddFailed)) },
            )
        }
    }

    fun encryptDrive(password: String, hint: String = "") = secure {
        repository.encryptDrive(it.id, password)
        keepHint(it.id, password, hint)
    }

    fun changeDrivePassword(old: String, new: String, hint: String = "") = secure {
        repository.changePassword(it.id, old, new)
        keepHint(it.id, new, hint)
    }

    /** The password is set by now: a hint that could not be kept does not say it failed. */
    private fun keepHint(id: Int, password: String, hint: String) {
        if (hint.isNotBlank()) runCatching { repository.setPasswordHint(id, password, hint.trim()) }
    }

    /** The hint to show where drive [id]'s password is asked. */
    suspend fun drivePasswordHint(id: Int): String? =
        withContext(io) { runCatching { repository.drivePasswordHint(id) }.getOrNull() }

    private fun secure(act: (Drive) -> Unit) {
        val drive = state.drive ?: return
        if (login == null || state.readOnly || state.offline || asking) return
        asking = true
        val mine = session0
        set(state.copy(passwordNote = null))
        scope.launch {
            val result = attempt { act(drive) }
            asking = false
            if (session0 !== mine) return@launch
            result.fold(
                {
                    val now = repository.drives.find { it.id == drive.id } ?: drive
                    set(
                        state.copy(
                            passwordNote = PasswordNote.Done,
                            drive = if (state.drive?.id == drive.id) now else state.drive,
                            drives = state.drives.map { if (it.id == drive.id) now else it },
                        ),
                    )
                },
                {
                    val note = when ((it as? BridgeException.Failed)?.code) {
                        "bad_password" -> PasswordNote.Wrong
                        "read_only" -> PasswordNote.OnPc
                        "unsupported_schema" -> PasswordNote.Newer
                        else -> PasswordNote.Failed
                    }
                    set(state.copy(passwordNote = note))
                },
            )
        }
    }

    /** Renames the open drive, on the phone and in its channel. */
    fun renameDrive(name: String) {
        val drive = state.drive ?: return
        val wanted = name.trim()
        if (wanted.isEmpty() || wanted == drive.name) return
        fun Drive.renamed() = if (id == drive.id) copy(name = wanted) else this
        fun done() = set(
            state.copy(drive = state.drive?.renamed(), drives = state.drives.map { it.renamed() }, renameFailed = false),
        )
        if (login == null) return done()
        val mine = session0
        set(state.copy(renameFailed = false))
        scope.launch {
            val result = attempt { repository.renameDrive(drive.id, wanted) }
            if (session0 !== mine) return@launch
            result.fold({ done() }, { set(state.copy(renameFailed = true)) })
        }
    }

    /** The key of the drive being removed or deleted: nothing of it starts meanwhile. */
    private var leaving: String? = null

    /** Share copies and what else the activity holds of a drive that is gone. */
    var onDriveGone: () -> Unit = {}

    /** Whether other devices have the open drive; when that cannot be known, they may. */
    suspend fun driveShared(): Boolean {
        val id = state.drive?.id ?: return true
        return withContext(io) { runCatching { repository.driveShared(id) }.getOrDefault(true) }
    }

    /** Whether removing the open drive destroys half of its password recovery; unread, it may. */
    suspend fun holdsRecoveryHalf(): Boolean {
        val id = state.drive?.id ?: return false
        return withContext(io) { runCatching { repository.holdsRecoveryHalf(id) }.getOrDefault(true) }
    }

    /** Takes the open drive off this phone; Telegram keeps it. */
    fun removeDrive() = takeDown(everywhere = false)

    /** Deletes the open drive from Telegram and from this phone. There is no undo. */
    fun deleteDrive() = takeDown(everywhere = true)

    private fun takeDown(everywhere: Boolean) {
        val drive = state.drive ?: return
        if (state.screen != Screen.Main || state.removing) return
        fun say(note: RemoveNote) = set(state.copy(removing = false, removeNote = note))
        // A copy still being written would land after the drive's data was dropped.
        // A recovery set-up still running would keep a secret for a drive already gone.
        // So would what a ZIP or an extraction is writing.
        val atWork = asking || backingUp || writing > 0 || unzip.running || zipping != null
        if (atWork || state.keeping != null || recovery.busy) return say(RemoveNote.Busy)
        val key = repository.driveKey(drive)
        if (!everywhere && key != null && sends.load().any { it.drive == key }) return say(RemoveNote.Unsent)
        asking = true
        leaving = key
        // Stopped, not cancelled: if Telegram refuses, they go on from where they were.
        for ((id, send) in sending) {
            val cancel = send.cancel ?: continue
            if (send.saved.drive != key) continue
            paused[id] = cancel
            cancel.pause()
        }
        set(state.copy(removing = true, removeNote = null))
        val mine = session0
        scope.launch {
            val result = attempt {
                if (everywhere) {
                    repository.deleteDrive(drive.id, ::dropDriveData)
                } else {
                    repository.removeDrive(drive.id, ::dropDriveData)
                }
            }
            asking = false
            leaving = null
            if (session0 !== mine) return@launch
            result.fold(
                { left(key) },
                { failure ->
                    say(
                        when ((failure as? BridgeException.Failed)?.code) {
                            "unsent" -> RemoveNote.Unsent
                            "in_use" -> RemoveNote.InUse
                            "flood_wait" -> RemoveNote.Wait
                            "unsupported_schema" -> RemoveNote.Newer
                            "network_timeout", "network_transient" -> RemoveNote.Unreachable
                            else -> RemoveNote.Failed
                        },
                    )
                    resumeInterrupted()
                },
            )
        }
    }

    /** What the app keeps of drive [key] outside the bridge: called while it is being removed. */
    private fun dropDriveData(key: String) {
        sends.save(sends.load().filterNot { it.drive == key })
        backups.forget(key)
        fun others(all: List<String>) = all.filterNot { it.startsWith("$key/") }
        marks.stars = others(marks.stars)
        marks.opened = others(marks.opened)
        marks.folders = others(marks.folders)
        marks.kept = others(marks.kept)
        marks.left = others(marks.left)
        kept.clear(key)
        onDriveGone()
    }

    /** The open drive is gone: back to the list of those that are left. */
    private fun left(key: String?) {
        if (key != null) sending.values.removeAll { it.saved.drive == key }
        picked.removeAll { it.startsWith("$key/") }
        // A drive's number is its place in the list, which the later ones now take over.
        numbering = Any()
        catalogs.clear()
        listed.clear()
        watched.clear()
        place = null
        preparing = null
        opening = null
        // Read by the drive's number, which is the next one's now.
        recovery.clear()
        set(
            state.copy(
                screen = Screen.Drives, drives = repository.drives, drive = null, switchingFrom = null,
                entries = emptyList(), folderId = null, fileId = null, viewer = null, query = "",
                selected = emptySet(), uploads = emptyList(), cancelId = null, cancelled = null, trash = null,
                backupFolders = emptyList(), backupUnreadable = emptySet(), stars = emptyList(),
                keptFolders = emptyList(), unkept = emptySet(), opened = emptyList(), tab = Tab.Home,
                removing = false, removeNote = null, passwordNote = null, renameFailed = false, readOnly = false,
                catalogError = false, zipNote = null,
            ),
        )
        onUploadAction(false)
        discover()
    }

    /** Which drive each number means: new once one is removed. */
    private var numbering = Any()

    private val thumbnails = object : android.util.LruCache<List<Any?>, Bitmap>(16 * 1024 * 1024) {
        override fun sizeOf(key: List<Any?>, value: Bitmap) = value.byteCount
    }

    /** The files that were read and have no picture: reading them again would only spend data. */
    private val pictureless = android.util.LruCache<List<Any?>, Unit>(20_000)

    /** Two at a time: each one may be a read from Telegram. */
    private val reading = Semaphore(2)

    /** The picture of the file [id] of the open drive; null when there is none to show. */
    suspend fun thumbnail(id: Int): Bitmap? {
        val drive = state.drive?.id ?: return null
        val mine = session0
        val entry = state.entries.find { it.id == id }
        // With its size and time of change: a file written again has another picture.
        val key = listOf(mine, numbering, drive, id, entry?.size, entry?.changedMs)
        val mode = thumbnailMode()
        if (mode == Thumbnails.OFF) return null
        thumbnails.get(key)?.let { return it }
        if (pictureless.get(key) != null || mode == Thumbnails.WIFI && metered()) return null
        // Offline, only what is on the phone can be read.
        if (state.offline && entry?.onPhone != true) return null
        if (!onScreen()) return null
        return reading.withPermit {
            // A failure is a read that did not happen; a success without a picture is a file with none.
            val read = attempt { repository.thumbnail(id)?.let { runCatching { decodeThumbnail(it) }.getOrNull() } }
            // Another drive opened meanwhile: the same number there is another file.
            if (state.drive?.id != drive || mine !== session0 || !onScreen()) return@withPermit null
            read.onSuccess { if (it == null) pictureless.put(key, Unit) else thumbnails.put(key, it) }.getOrNull()
        }
    }

    fun openDrive(id: Int) {
        val drive = state.drives.find { it.id == id } ?: return
        opening = null
        if (drive.encrypted && !repository.opensAlone(drive)) {
            set(state.copy(screen = Screen.DrivePassword, drive = drive, error = null))
        } else {
            enter(drive)
        }
    }

    fun setResumeOnAdd(resume: Boolean) {
        sends.resumeOnAdd = resume
        set(state.copy(resumeOnAdd = resume))
    }

    fun setVerifyUploads(on: Boolean) = storage { repository.setVerifyUploads(on) }

    fun setReadCacheSize(gigabytes: Int) = storage { repository.setReadCacheLimit(cacheBytes(gigabytes)) }

    fun clearReadCache() = storage { repository.clearReadCache() }

    fun applySpeedLimits(prefs: SharedPreferences) = storage { repository.applySpeedLimits(prefs) }

    val proxies get() = repository.proxies

    fun saveProxy(proxy: Proxy) {
        scope.launch {
            val unsaved = withContext(proxyIo) {
                val saving = runCatching { repository.proxies.save(proxy) }
                // A proxy that was kept and cannot be used fails too: that one is not lost.
                saving.isFailure && runCatching { repository.proxies.load() }.getOrNull() != proxy
            }
            set(state.copy(proxyUnsaved = unsaved))
        }
    }

    fun proxyUnsavedRead() = set(state.copy(proxyUnsaved = false))

    /** Changing the cache deletes files: not on the main thread. */
    private fun storage(act: () -> Unit) {
        scope.launch { withContext(io) { runCatching(act) } }
    }

    fun setAskPassword(ask: Boolean) {
        repository.asksDrivePassword = ask
        set(state.copy(askPassword = ask))
    }

    fun unlockDrive(password: String) {
        val drive = state.drive ?: return
        when {
            password.isEmpty() -> fail(SignInError.PasswordEmpty)
            login != null -> open(drive, password)
            password != FakeRepository.DRIVE_PASSWORD -> fail(SignInError.DrivePasswordWrong)
            else -> show(drive, catalogs[drive.id] ?: repository.entries)
        }
    }

    private fun enter(drive: Drive) {
        if (login == null) show(drive, catalogs[drive.id] ?: repository.entries) else open(drive, null)
    }

    /** A real drive: restoring its file list can take a while. */
    private fun open(drive: Drive, password: String?) {
        if (asking) return
        asking = true
        watched.clear()
        val mine = session0
        scope.launch {
            val result = attempt {
                repository.open(drive, password)
                repository.entries
            }
            // Read after the list is up: asking Telegram must not hold it back.
            asking = false
            if (session0 !== mine) return@launch
            result.fold(
                {
                    show(drive, onPhone(it))
                    reloadSends()
                    resumeInterrupted()
                    showBackups()
                    change()
                    backUp()
                },
                {
                    if ((it as? BridgeException.Failed)?.code == "bad_password") {
                        set(state.copy(screen = Screen.DrivePassword, drive = drive, error = SignInError.DrivePasswordWrong))
                    } else {
                        val note = if (savedByNewer(it)) DriveNote.Newer else DriveNote.AddFailed
                        set(state.copy(screen = Screen.Drives, addNote = note))
                    }
                },
            )
        }
    }

    /** Makes a change on the drive open now: switching while it runs does not move it to another. */
    private fun edit(act: suspend Repository.() -> Unit) {
        if (!onScreen()) return refuse()
        val drive = repository.held()
        // Opened in between, what is held is not the screen's.
        if (!onScreen()) return refuse()
        change { drive.act() }
    }

    private fun refuse() {
        set(state.copy(catalogError = true))
        reclaim()
    }

    /** Changes a real drive, then reads it again: what it holds is what is shown. */
    private fun change(act: suspend () -> Unit = {}) {
        val mine = session0
        val drive = state.drive
        scope.launch {
            refreshing++
            try {
                val done = attempt { act() }
                if (session0 !== mine || state.drive != drive) return@launch
                // Another drive's list is not to be shown as this one's.
                if (!onScreen()) return@launch if (done.isFailure) refuse() else reclaim()
                // Out of reach, it is tried again after the next change.
                val synced = attempt { repository.sync() }
                val readOnly = synced.getOrDefault(state.readOnly)
                val read = attempt { repository.entries }
                val bin = if (state.trash == null) null else attempt { repository.trash() }
                if (session0 !== mine || state.drive != drive) return@launch
                if (!onScreen()) return@launch reclaim()
                val entries = read.map(::onPhone).getOrDefault(state.entries)
                val failed = done.isFailure || read.isFailure || bin?.isFailure == true
                // Closed meanwhile, it stays closed.
                val trash = state.trash?.let { bin?.getOrNull() ?: it }
                val trashRead = state.trashRead || bin?.isSuccess == true
                // The open folder may be gone: hidden by a setting, or removed on another device.
                val away = archived(entries)
                val folderId = state.folderId?.takeIf { id -> id !in away && entries.any { it.id == id } }
                // Out of reach says nothing new about the drive's file list.
                val newerDrive = savedByNewer(synced.exceptionOrNull()) || synced.isFailure && state.newerDrive
                set(state.copy(entries = entries, folderId = folderId, readOnly = readOnly, newerDrive = newerDrive, catalogError = failed, trash = trash, trashRead = trashRead))
                // The service leaves a drive held by a newer list: what is queued starts again.
                if (synced.isSuccess) foregrounded()
                dropMovedOut()
                // On its own only off mobile data.
                if (!metered()) keepMarked()
            } finally {
                refreshing--
            }
        }
    }

    /** Brings in what another device changed on the open drive. */
    fun refreshDrive() = change()

    private fun show(drive: Drive, entries: List<Entry>) {
        // A catalog read anew has none of the finished uploads yet; a kept one has them.
        if (!repository.demo) listed.clear()
        // Only for the drive it was taken on, and only if it got past the drive.
        val kept = place?.takeIf { it.size > 2 && it[1] == "${drive.id}" }
        place = null
        // What is no longer there is left out.
        val away = archived(entries)
        val folder = entries.find { it.isFolder && it.id !in away && "${it.id}" == kept?.get(2) }?.id
        val file = entries.find { !it.isFolder && it.parent == folder && "${it.id}" == kept?.get(3) }?.id
        set(
            state.copy(
                cancelled = state.cancelled?.takeIf { state.drive?.id == drive.id },
                screen = Screen.Main, drive = drive, switchingFrom = null, error = null, entries = entries,
                readOnly = false,
                newerDrive = false,
                trash = null,
                emptyingTrash = false,
                archive = null,
                archiveTaken = false,
                tab = kept?.let { Tab.valueOf(it[4]) } ?: Tab.Home,
                folderId = folder, fileId = file, query = kept?.get(5).orEmpty(),
                byName = kept?.getOrNull(6) == "true",
            ),
        )
        set(marked(state))
        refresh()
    }

    fun openTrash() {
        if (state.screen != Screen.Main) return
        set(state.copy(trash = emptyList(), trashRead = false))
        change()
    }

    fun restoreTrashed(id: Int) = edit { restore(id) }

    fun askEmptyTrash() = set(state.copy(emptyingTrash = true))

    fun keepTrash() = set(state.copy(emptyingTrash = false))

    fun emptyTrash() {
        keepTrash()
        edit { emptyTrash() }
    }

    /** Back to the list of drives, still signed in: the queue is left alone. */
    fun switchDrive() {
        if (state.screen != Screen.Main) return
        unzip.stop()
        preparing = null
        set(state.copy(screen = Screen.Drives, switchingFrom = state.drive, opening = false, cancelled = null, addNote = null, searchFailed = false, unkept = emptySet()))
        discover()
    }

    /** An upload with no drive named is in a queue of the open one. */
    private fun onOpenDrive(drive: Int?) = drive == null || drive == state.drive?.id

    private fun driveOf(upload: Int) = (executor as? FakeUploadExecutor)?.driveOf(upload)

    private fun folderOf(upload: Int) = (executor as? FakeUploadExecutor)?.folderOf(upload)

    fun openFile(id: Int) {
        markOpened(id)
        set(marked(state.copy(fileId = id, saveNote = null, handOutNote = null, fromGallery = false)))
    }

    private fun markOpened(id: Int) {
        val prefix = markPrefix()
        val rest = marks.opened.filterNot { it.startsWith("$prefix$id/") }
        marks.opened = listOf("$prefix$id/${LocalDate.now().toEpochDay()}") + rest.take(MOST_OPENED)
    }

    /** A file is shown in its folder, so that back leads there. */
    fun openFromHome(id: Int) {
        val entry = state.entries.find { it.id == id } ?: return
        val folder = if (entry.isFolder) entry.id else entry.parent
        set(state.copy(tab = Tab.Files, folderId = folder, fileId = null, query = ""))
        if (!entry.isFolder) openFile(id)
    }

    fun openFromGallery(id: Int) {
        openFromHome(id)
        if (state.fileId != null) set(state.copy(fromGallery = true))
    }

    fun toggleStar(id: Int) {
        val mark = "${markPrefix()}$id"
        marks.stars = if (mark in marks.stars) marks.stars - mark else marks.stars + mark
        set(marked(state))
    }

    private fun markPrefix() = "${screenDrive() ?: state.drive?.id}/"

    /** [state] with the open drive's stars and opened files. */
    private fun marked(state: AppState): AppState {
        val prefix = markPrefix()
        fun mine(all: List<String>) = all.filter { it.startsWith(prefix) }.map { it.removePrefix(prefix) }
        return state.copy(
            stars = mine(marks.stars).mapNotNull(String::toIntOrNull),
            keptFolders = mine(marks.folders).mapNotNull(String::toIntOrNull),
            opened = mine(marks.opened).mapNotNull {
                val id = it.substringBefore('/').toIntOrNull() ?: return@mapNotNull null
                val day = it.substringAfter('/').toLongOrNull() ?: return@mapNotNull null
                id to LocalDate.ofEpochDay(day)
            },
        )
    }

    /** The key of the drive on screen, which what is saved or shared has to be read from. */
    val screenKey: String? get() = state.drive?.let(repository::driveKey)

    /** Asks the system where to save this file. */
    var onSave: (Entry) -> Unit = {}

    /** Asks for a copy of this file to share. */
    var onShare: (Entry) -> Unit = {}

    /** The copy to share is ready. */
    var onShareReady: (File) -> Unit = {}

    var onSignOut: () -> Unit = {}

    /** Puts a copy on the clipboard; throws when it cannot. */
    var onCopy: (File) -> Unit = {}

    /** The copy being made, null when there is none. One no longer wanted stops being fetched. */
    private var preparing: Preparing? = null
        set(value) {
            if (field !== value) field?.job?.cancel()
            field = value
        }

    /** The copy on screen that another app was given. */
    private var lent: File? = null

    /** The copy being made: of which file, and whether to look at it here. */
    private class Preparing(val file: Int, val view: Boolean) {
        var job: Job? = null
    }

    /** The drive [AppState.entries] belongs to, also while another one is being chosen. */
    private val listedDrive get() = (state.switchingFrom ?: state.drive)?.id

    /** Null while there is nothing to fetch the open file from. */
    private fun reachable() = state.file?.takeIf { it.onPhone || !state.offline }

    fun download() {
        val file = reachable()?.takeUnless { state.offline } ?: return
        if (!onScreen()) return refuse()
        set(state.copy(saveNote = null))
        onSave(file)
    }

    /** Fills the place picked for file [id]; [write] leaves nothing behind when it throws. */
    fun saving(
        id: Int,
        document: String = "",
        listing: Pair<String, Long>? = state.entries.find { it.id == id }?.let { it.name to it.size },
        write: suspend () -> Unit,
    ): Job {
        val mine = session0
        val drive = listedDrive
        val key = nextDownload++
        val control = SaveControl { done -> scope.launch { download(key) { it.copy(done = done) } } }
        // Listed once there is a document to fill; without one the save only reports its failure.
        if (listing != null && document.isNotEmpty()) {
            set(state.copy(downloads = state.downloads + Download(key, listing.first, listing.second, document)))
        }
        val job = scope.launch {
            val result = attempt { withContext(control) { write() } }
            downloading -= key
            download(key) {
                it.copy(status = if (result.isSuccess) DownloadStatus.Done else DownloadStatus.Failed)
            }
            // Signed out, or the files listed now are another drive's: the ids mean other files.
            if (session0 !== mine || listedDrive != drive) return@launch
            val saved = result.isSuccess
            val entries = state.entries.map { if (saved && it.id == id) it.copy(onPhone = true) else it }
            val note = when (result.exceptionOrNull()) {
                null -> FileNote.Downloaded
                is DocumentOccupied -> FileNote.SaveOccupied
                else -> FileNote.SaveFailed
            }
            // download() cleared the note, so a failure here is another save's: a success does not hide it.
            val hides = saved && state.saveNote.let { it != null && it != FileNote.Downloaded }
            set(state.copy(entries = entries, saveNote = if (state.fileId == id && !hides) note else state.saveNote))
        }
        if (job.isActive) downloading[key] = control to job
        return job
    }

    /** The downloads still running, to pause them or to stop them on sign out. */
    private val downloading = mutableMapOf<Int, Pair<SaveControl, Job?>>()
    private var nextDownload = state.downloads.size + 1

    init {
        // Before any list of drives is read: finishing a removal moves the later ones up.
        runCatching {
            repository.finishRemovals { key ->
                dropDriveData(key)
                sending.values.removeAll { it.saved.drive == key }
            }
        }
        val cutOff = state.downloads.filter { it.cutOff }
        if (cutOff.isNotEmpty()) {
            scope.launch {
                withContext(copies) { cutOff.forEach(dropPartial) }
                // Written again as failed: once is enough, the place may be used by another file later.
                marks.downloads = state.downloads.takeLast(50).map(::savedLine)
            }
        }
    }

    private fun download(key: Int, change: (Download) -> Download) {
        if (state.downloads.none { it.key == key }) return
        set(state.copy(downloads = state.downloads.map { if (it.key == key) change(it) else it }))
    }

    fun toggleDownload(key: Int) {
        val control = downloading[key]?.first ?: return
        val pause = !control.paused.value
        download(key) { it.copy(status = if (pause) DownloadStatus.Paused else DownloadStatus.Active) }
        control.paused.value = pause
    }

    /** Stops a download; what it had written is deleted, and the file stays on the drive. */
    fun cancelDownload(key: Int) {
        downloading.remove(key)?.second?.cancel()
        set(state.copy(downloads = state.downloads.filterNot { it.key == key }))
    }

    /** Opens a finished download in another app. */
    var onOpenDownload: (Download) -> Unit = {}

    fun openDownload(key: Int) {
        state.downloads.find { it.key == key && it.status == DownloadStatus.Done }?.let(onOpenDownload)
    }

    /** The name a copy of [name] is offered under. A placeholder must not pass for the user's file. */
    fun offeredName(name: String) = if (state.demo) "DEMO-$name.txt" else name

    /** True when the copy asked for is to be looked at here, not sent to someone. */
    var viewing = false
        private set

    /** True when the copy asked for is for the clipboard. */
    var copying = false
        private set

    fun share() = handOut(view = false)

    /** Copies the open image, through the same copy that is shared. */
    fun copyImage() = handOut(view = false, clipboard = true)

    fun putOnClipboard(copy: File) {
        val done = runCatching { onCopy(copy) }.isSuccess
        set(state.copy(handOutNote = if (done) FileNote.Copied else FileNote.CopyFailed))
    }

    /** Gives the copy on screen to another app: from then on it is that app's to read. */
    fun openElsewhere(copy: File) {
        lent = copy
        onShareReady(copy)
    }

    /** Opens the open file in the app the person uses for its kind. */
    fun openWith() = handOut(view = true)

    private fun handOut(view: Boolean, clipboard: Boolean = false) {
        val file = reachable() ?: return
        // The id is the screen's drive's: on another one it is some other file.
        if (!onScreen()) return refuse()
        // Another file does not wait for this copy: asking for it drops this one.
        if (preparing?.file == file.id) return
        viewing = view
        copying = clipboard
        set(state.copy(handOutNote = null))
        onShare(file)
    }

    /** [copy] makes the file to hand out. It is dropped if its screen was left meanwhile. */
    @OptIn(DelicateCoroutinesApi::class)
    fun sharing(file: Entry, copy: suspend () -> File) {
        val open = viewing
        // The next file of the player's queue stays in the player.
        val queued = open && state.playback != null
        val failed = when {
            copying -> FileNote.CopyFailed
            open -> FileNote.OpenFailed
            else -> FileNote.ShareFailed
        }
        val mine = Preparing(file.id, open)
        preparing = mine
        set(state)
        // Atomic: a copy dropped before it could start still reaches the clean-up below.
        mine.job = scope.launch(start = CoroutineStart.ATOMIC) {
            var made: File? = null
            var handedOut = false
            try {
                // Entered even when already unwanted, and waited for: whatever it made is then known
                // here and deleted. One that suspends is stopped by the cancel it starts with.
                val result = coroutineScope {
                    async(copies, CoroutineStart.ATOMIC) { runCatching { copy().also { made = it } } }.await()
                }
                if (preparing !== mine || state.fileId != file.id) return@launch
                result.fold(
                    {
                        handedOut = true
                        // Kept until the next share, start or sign-out removes old copies.
                        // The person's own app wins; ours is for when there is none.
                        val extension = it.extension.lowercase()
                        val ours = queued || viewing && extension in VIEWABLE && !hasDefaultApp(it.name)
                        if (ours) set(state.copy(viewer = it, playback = playbackOf(file, extension)))
                        else onShareReady(it)
                    },
                    { set(state.copy(handOutNote = failed)) },
                )
            } finally {
                // Also when the screens closed while the copy was being made.
                if (!handedOut) made?.parentFile?.deleteRecursively()
                if (preparing === mine) {
                    preparing = null
                    set(state)
                }
            }
        }
    }

    /** The queue behind the copy of [file] about to be shown; null when it is not one to play. */
    private fun playbackOf(file: Entry, extension: String): Playback? = when {
        extension !in PLAYABLE -> null
        else -> state.playback?.copy(loaded = file.id)
            ?: Playback(PlayQueue(state.queueFor(file), file.id), file.id, archive = file.id in archived(state.entries))
    }

    private fun playback(change: (Playback) -> Playback) {
        val now = state.playback ?: return
        set(state.copy(playback = change(now)))
    }

    fun setPlaying(playing: Boolean) = playback { it.copy(playing = playing) }

    fun toggleShuffle() = playback { it.copy(queue = it.queue.shuffle(!it.queue.shuffled, random)) }

    fun cycleRepeat() = playback { it.copy(queue = it.queue.cycleRepeat()) }

    fun setSleep(choice: Sleep) = playback { it.copy(queue = it.queue.sleep(choice, uptime())) }

    fun playNext() = skip { it.next(random) }

    fun playPrevious() = skip { it.previous() }

    private fun skip(move: (PlayQueue) -> PlayQueue?) {
        val playback = state.playback ?: return
        turnTo(move(playback.queue.keep(state.playable(playback.archive))) ?: return)
    }

    /** The file being played came to its end. True when it is to start over. */
    fun playbackEnded(): Boolean {
        val playback = state.playback ?: return false
        val (queue, plays) = playback.queue.keep(state.playable(playback.archive)).ended(random)
        if (plays && queue.current != playback.loaded) {
            turnTo(queue)
            return false
        }
        set(state.copy(playback = playback.copy(queue = queue, playing = plays)))
        return plays
    }

    /** Plays the file [queue] is on, fetching it as opening it would: only now that its turn came. */
    private fun turnTo(queue: PlayQueue) {
        val playback = state.playback ?: return
        val file = state.entries.find { it.id == queue.current } ?: return
        // The copy on screen, asked for again: nothing to fetch.
        if (file.id == playback.loaded) {
            preparing = null
        } else {
            markOpened(file.id)
        }
        set(marked(state.copy(fileId = file.id, saveNote = null, handOutNote = null, playback = playback.copy(queue = queue, playing = true))))
        if (file.id == playback.loaded) return
        openWith()
        // Nothing was asked for: there is nowhere to fetch it from now.
        if (preparing?.file != file.id && state.playback?.pending == true) set(state.copy(handOutNote = FileNote.OpenFailed))
    }

    private suspend fun <T> attempt(work: suspend () -> T): Result<T> = try {
        Result.success(withContext(copies) { work() })
    } catch (cancelled: CancellationException) {
        throw cancelled
    } catch (failure: Exception) {
        Result.failure(failure)
    }

    fun setCatalogError(failing: Boolean) = set(state.copy(catalogError = failing))

    fun retryCatalog() {
        setCatalogError(false)
        if (login != null) change()
    }

    fun askDeleteFolder() {
        if (state.folder != null) set(state.copy(deletingFolder = true))
    }

    fun keepFolder() = set(state.copy(deletingFolder = false))

    /** Removes the open folder, what is inside it and the uploads heading there. */
    fun deleteFolder() {
        val folder = state.folder ?: return
        if (state.readOnly) return set(state.copy(deletingFolder = false))
        if (login != null) {
            set(state.copy(folderId = folder.parent, query = "", deletingFolder = false))
            return edit { deleteFolder(folder.id) }
        }
        val gone = mutableSetOf(folder.id)
        do {
            val inside = state.entries.filter { it.parent in gone && it.id !in gone }.map { it.id }
            gone += inside
        } while (inside.isNotEmpty())
        set(
            state.copy(
                entries = state.entries.filterNot { it.id in gone },
                folderId = folder.parent,
                query = "",
                deletingFolder = false,
                cancelId = null,
                cancelled = state.cancelled?.takeUnless { it.folder in gone && onOpenDrive(it.drive) },
            ),
        )
        // Every drive numbers its own folders. Read now: the queue answers later, maybe on another drive.
        val drive = state.drive?.id
        cancelJobs { folderOf(it.id.toInt()) in gone && driveOf(it.id.toInt()).let { of -> of == null || of == drive } }
    }

    /** [wanted] in the open folder, numbered if the name is taken there. */
    private fun nameIn(parent: Int?, wanted: String, but: Int? = null) = freeName(
        wanted.trim(),
        state.entries.filter { it.parent == parent && it.id != but }.map { nameKey(it.name) }.toSet(),
    )

    private fun valid(name: String) = name.isNotBlank() && '/' !in name

    /** True when the phone has an app chosen for files of this name. */
    var hasDefaultApp: (String) -> Boolean = { false }

    /** Puts a file or folder in [parent], null being the top of the drive. */
    fun move(id: Int, parent: Int?) {
        val entry = state.entries.find { it.id == id } ?: return
        if (state.readOnly || parent == entry.parent) return
        // A folder cannot go inside itself.
        if (id in generateSequence(parent) { at -> state.entries.find { it.id == at }?.parent }) return
        val free = nameIn(parent, entry.name, id)
        // The open file stays open, now in the folder it went to.
        if (state.fileId == id) set(state.copy(folderId = parent))
        if (login != null) return edit { move(id, parent, free) }
        set(state.copy(entries = state.entries.map { if (it.id == id) it.copy(parent = parent, name = free) else it }))
    }

    internal fun update(next: (AppState) -> AppState) = set(next(state))

    /** Moves things in or out of the archive (Archive.kt); [act] gets the folders still being sent into. */
    internal fun rearrange(act: Repository.(Set<Int>) -> Unit) {
        if (state.readOnly) return
        val queued = state.uploads.filter { it.status != UploadStatus.Done && onOpenDrive(it.drive) }.map { it.folder }
        val inParts = sending.values.filter { it.saved.drive == repository.openDrive }.map { it.saved.parent }
        val receiving = (queued + inParts).filterNotNull().toSet()
        if (login != null) return edit { act(receiving) }
        val demo = MemoryDrive(state.entries) { nextId++ }
        demo.act(receiving)
        set(state.copy(entries = demo.entries))
    }

    fun createFolder(name: String) {
        if (!valid(name) || state.readOnly) return
        if (login != null) {
            val parent = state.folderId
            val free = nameIn(parent, name)
            set(state.copy(query = ""))
            return edit { createFolder(parent, free) }
        }
        val folder = Entry(nextId++, nameIn(state.folderId, name), state.folderId, true, 0, LocalDate.now(), true)
        set(state.copy(entries = state.entries + folder, query = ""))
    }

    fun rename(id: Int, name: String) {
        val entry = state.entries.find { it.id == id } ?: return
        if (!valid(name) || state.readOnly) return
        val free = nameIn(entry.parent, name, id)
        if (login != null) return edit { rename(id, free) }
        set(state.copy(entries = state.entries.map { if (it.id == id) it.copy(name = free) else it }))
    }

    fun deleteFile(id: Int) {
        if (state.readOnly || state.entries.none { it.id == id && !it.isFolder }) return
        if (login != null) {
            set(state.copy(fileId = null))
            return edit { delete(id) }
        }
        set(state.copy(entries = state.entries.filterNot { it.id == id }, fileId = null))
    }

    fun askSignOut() = set(state.copy(askingSignOut = true))

    fun staySignedIn() = set(state.copy(askingSignOut = false))

    /** What the phone holds of the account's files outside its drives, and the list of it. */
    private fun dropAccountCopies() {
        downloading.values.toList().forEach { it.second?.cancel() }
        downloading.clear()
        marks.downloads = emptyList()
        // No copy stays, so no choice about one does.
        marks.kept = emptyList()
        marks.left = emptyList()
        kept.clear()
        onSignOut()
    }

    fun signOut() {
        unzip.close()
        cancelZip()
        jobs.dismiss()
        asked = null
        dropAccountCopies()
        recovery.clear()
        place = null
        preparing = null
        search = null
        session0 = Any()
        catalogs.clear()
        listed.clear()
        set(signedOut().copy(offline = state.offline))
        if (login == null) return cancelJobs { true }
        // What is queued stays on the phone for the next sign-in: cancelling would delete the files.
        repository.close()
        // A list that cannot be removed now is removed before the next sign-in.
        runCatching { repository.forget() }
        onUploadAction(false)
        scope.launch { attempt { newCancellation().use { login.logOut(it) } } }
    }

    // A file opened from "Archived" closes with it.
    fun select(tab: Tab) = set(state.copy(tab = tab, removeNote = null, selected = emptySet(), fromGallery = false, viewer = null, askingSignOut = false, trash = null, emptyingTrash = false, archive = null, fileId = state.fileId.takeIf { state.archive == null }))

    fun open(folderId: Int) = set(state.copy(folderId = folderId, query = "", selected = emptySet()))

    /** [entries] of the open drive, saying which have a copy on the phone. */
    private fun onPhone(entries: List<Entry>): List<Entry> {
        val drive = repository.openDrive ?: return entries
        return entries.map { if (!it.isFolder && kept.has(drive, it)) it.copy(onPhone = true) else it }
    }

    /** Marks of the files asked for over mobile data: only these are copied over it. */
    private val picked = mutableSetOf<String>()

    fun keepOffline(id: Int, keep: Boolean) {
        // A copy finishing after the drive's were cleared would stay on the phone.
        if (state.removing) return
        if (!onScreen()) return reclaim()
        val drive = repository.openDrive ?: return
        val file = state.entries.find { it.id == id && !it.isFolder } ?: return
        fun flagged(on: Boolean) = state.entries.map { if (it.id == id) it.copy(onPhone = on) else it }
        val mark = "${markPrefix()}$id"
        marks.kept = if (keep) marks.kept - mark + mark else marks.kept - mark
        marks.left = if (keep) marks.left - mark else marks.left - mark + mark
        if (keep && metered()) picked += mark else picked -= mark
        if (!keep) {
            kept.drop(drive, file)
            return set(state.copy(entries = flagged(false)))
        }
        if (state.offline || state.keeping != null) return
        val mine = session0
        set(state.copy(keeping = id, handOutNote = null))
        scope.launch {
            val result = attempt { kept.keep(drive, file) }
            // Signed out while copying: what was written goes too.
            if (session0 !== mine) return@launch kept.clear()
            val here = repository.openDrive == drive
            picked -= mark
            set(
                state.copy(
                    keeping = null,
                    entries = if (here && result.isSuccess) flagged(true) else state.entries,
                    handOutNote = if (result.isFailure) FileNote.KeepFailed else state.handOutNote,
                ),
            )
            // What was chosen while this one was being copied.
            if (here) keepMarked(failed = if (result.isFailure) setOf(id) else emptySet())
        }
    }

    fun keepFolderOffline(id: Int, keep: Boolean) {
        if (!onScreen()) return reclaim()
        val drive = repository.openDrive ?: return
        val mark = "${markPrefix()}$id"
        marks.folders = if (keep) marks.folders - mark + mark else marks.folders - mark
        set(marked(state))
        val prefix = markPrefix()
        if (keep) {
            // Asked for again as a whole: what was let go one by one comes back.
            val inside = state.filesIn(id).map { "$prefix${it.id}" }.toSet()
            marks.left = marks.left - inside
            if (metered()) picked += inside
            return keepMarked()
        }
        // What another kept folder also holds stays, and so does what was chosen by itself.
        val still = state.keptFolders.flatMapTo(mutableSetOf()) { folder -> state.filesIn(folder).map { it.id } }
        val gone = state.filesIn(id).filter { it.id !in still && "$prefix${it.id}" !in marks.kept }
        gone.forEach { kept.drop(drive, it) }
        val dropped = gone.mapTo(mutableSetOf()) { it.id }
        set(state.copy(entries = state.entries.map { if (it.id in dropped) it.copy(onPhone = false) else it }))
    }

    /** A file a PC moved out of a kept folder loses the copy that folder made. It stays on the drive. */
    private fun dropMovedOut() {
        val drive = repository.openDrive ?: return
        if (!onScreen()) return
        val prefix = markPrefix()
        val inside = state.keptFolders.flatMap(state::filesIn).mapTo(mutableSetOf()) { "$prefix${it.id}" }
        val chosen = marks.kept.toSet()
        val followed = marks.followed.toSet() +
            state.entries.filter { it.onPhone && "$prefix${it.id}" in inside }.map { "$prefix${it.id}" }
        // Outside the recycle bin only: a deleted file keeps its copy. An archived one has left the folder.
        val bin = binned(state.entries)
        val out = state.entries.filter {
            !it.isFolder && it.id !in bin && "$prefix${it.id}".let { m -> m in followed && m !in inside }
        }
        out.filter { "$prefix${it.id}" !in chosen }.forEach { kept.drop(drive, it) }
        val left = out.mapTo(mutableSetOf()) { "$prefix${it.id}" }
        marks.followed = (followed - left - chosen).toList()
        val dropped = out.filter { "$prefix${it.id}" !in chosen }.mapTo(mutableSetOf()) { it.id }
        if (dropped.isNotEmpty()) {
            set(state.copy(entries = state.entries.map { if (it.id in dropped) it.copy(onPhone = false) else it }))
        }
    }

    /** The files a copy is asked of: those in the kept folders and those chosen by themselves. */
    private fun wanted(): List<Entry> {
        val prefix = markPrefix()
        val left = marks.left.toSet()
        val chosen = marks.kept.toSet()
        val folders = state.keptFolders.flatMap(state::filesIn).filter { "$prefix${it.id}" !in left }
        return (folders + state.entries.filter { !it.isFolder && "$prefix${it.id}" in chosen }).distinctBy { it.id }
    }

    /**
     * Copies to the phone, one at a time, what was asked to be kept and is not there. [failed] is skipped until
     * the next round. Over mobile data only what was asked for there is copied.
     */
    private fun keepMarked(failed: Set<Int> = emptySet()) {
        val drive = repository.openDrive ?: return
        if (state.offline || state.removing || state.keeping != null || !onScreen()) return
        val prefix = markPrefix()
        val file = wanted().firstOrNull {
            !it.onPhone && it.id !in failed && (!metered() || "$prefix${it.id}" in picked)
        } ?: return
        val mine = session0
        val earlier = if (failed.isEmpty()) null else state.handOutNote
        set(state.copy(keeping = file.id, handOutNote = earlier))
        scope.launch {
            val result = attempt { kept.keep(drive, file) }
            // Signed out while copying: what was written goes too.
            if (session0 !== mine) return@launch kept.clear()
            val here = repository.openDrive == drive
            picked -= "$prefix${file.id}"
            // Switched off while copying: neither a copy nor a failure.
            val asked = !here || wanted().any { it.id == file.id }
            if (!asked) kept.drop(drive, file)
            val done = asked && result.isSuccess
            val broken = asked && result.isFailure
            val entries = if (here && done) {
                state.entries.map { if (it.id == file.id) it.copy(onPhone = true) else it }
            } else {
                state.entries
            }
            val mark = "$prefix${file.id}"
            if (done && mark !in marks.kept && mark !in marks.followed) marks.followed = marks.followed + mark
            val note = if (broken) FileNote.KeepFailed else state.handOutNote
            val unkept = if (broken) state.unkept + file.id else state.unkept - file.id
            set(state.copy(keeping = null, entries = entries, handOutNote = note, unkept = unkept))
            if (here) keepMarked(if (broken) failed + file.id else failed)
        }
    }

    fun toggleSelect(id: Int) {
        if (state.readOnly || state.entries.none { it.id == id }) return
        set(state.copy(selected = if (id in state.selected) state.selected - id else state.selected + id))
    }

    fun clearSelection() = set(state.copy(selected = emptySet()))

    fun moveSelected(parent: Int?) {
        // A folder cannot go inside itself.
        val into = generateSequence(parent) { at -> state.entries.find { it.id == at }?.parent }.toSet()
        val chosen = state.entries.filter { it.id in state.selected && it.parent != parent && it.id !in into }
        set(state.copy(selected = emptySet()))
        if (state.readOnly || chosen.isEmpty()) return
        // Named together, so that two of them of one name do not clash.
        val taken = state.entries.filter { it.parent == parent }.map { nameKey(it.name) }.toMutableSet()
        val names = chosen.associate { entry ->
            entry.id to freeName(entry.name, taken).also { taken += nameKey(it) }
        }
        if (login != null) return edit { for ((id, name) in names) move(id, parent, name) }
        set(state.copy(entries = state.entries.map { e -> names[e.id]?.let { e.copy(parent = parent, name = it) } ?: e }))
    }

    /** To the recycle bin, folders with what is inside. */
    fun deleteSelected() {
        val picked = state.selected
        val above = { at: Int? -> state.entries.find { it.id == at }?.parent }
        // What is in a chosen folder goes with it: deleted again in the bin, it would be gone for good.
        val chosen = state.entries.filter { entry ->
            entry.id in picked && generateSequence(entry.parent, above).none { it in picked }
        }
        set(state.copy(selected = emptySet()))
        if (state.readOnly || chosen.isEmpty()) return
        if (login != null) {
            return edit {
                for (entry in chosen) if (entry.isFolder) deleteFolder(entry.id) else delete(entry.id)
            }
        }
        val gone = chosen.map { it.id }.toMutableSet()
        do {
            val more = state.entries.filter { it.parent in gone && it.id !in gone }.map { it.id }
            gone += more
        } while (more.isNotEmpty())
        set(state.copy(entries = state.entries.filterNot { it.id in gone }))
    }

    fun search(query: String) = set(state.copy(query = query))

    fun toggleSort() = set(state.copy(byName = !state.byName))

    /**
     * [holdUploads]: also stop the queue, as the testers' switch does. Not for the real network: it is
     * watched only while the screen shows, and the upload service deals with its absence itself.
     */
    fun setOffline(offline: Boolean, holdUploads: Boolean = true) {
        if (offline == state.offline) return
        set(state.copy(offline = offline))
        if (holdUploads) onOffline(offline)
        if (!offline) discover()
        if (!offline && state.screen == Screen.Phone) start()
        if (!offline && state.current != null) onUploadAction(false)
    }

    /** True while back has somewhere to go inside the app. */
    val canGoBack: Boolean
        get() = state.connectionFailed || when (state.screen) {
            Screen.Phone -> false
            Screen.Drives -> state.switchingFrom != null
            Screen.Main ->
                state.tab != Tab.Home || state.trash != null || state.archive != null || state.selected.isNotEmpty()
            else -> true
        }

    fun back(): Boolean {
        if (!canGoBack) return false
        opening = null
        when {
            state.connectionFailed -> set(state.copy(connectionFailed = false))
            state.selected.isNotEmpty() -> clearSelection()
            state.screen == Screen.DrivePassword -> {
                place = null
                show(Screen.Drives)
            }
            // It was open already, so no password again.
            state.screen == Screen.Drives -> {
                set(state.copy(screen = Screen.Main, drive = state.switchingFrom, switchingFrom = null))
                reclaim()
            }
            state.screen != Screen.Main -> show(Screen.Phone)
            state.viewer != null -> set(state.copy(viewer = null))
            state.trash != null -> set(state.copy(trash = null, emptyingTrash = false))
            state.archive != null -> archiveBack()
            state.tab == Tab.Files && state.fileId != null && state.fromGallery ->
                set(state.copy(tab = Tab.Gallery, fileId = null, fromGallery = false, saveNote = null, handOutNote = null))
            state.tab == Tab.Files && state.fileId != null -> set(state.copy(fileId = null, saveNote = null, handOutNote = null))
            state.tab == Tab.Files && state.folderId != null -> set(state.copy(folderId = state.folder?.parent, query = ""))
            else -> select(Tab.Home)
        }
        return true
    }

    /** Files shared by another app, until a drive is on screen to take them. */
    private var incoming: (() -> List<PickedFile>)? = null

    fun receive(read: () -> List<PickedFile>) {
        val before = incoming
        incoming = { before?.invoke().orEmpty() + read() }
        takeIncoming()
    }

    private fun takeIncoming() {
        val read = incoming ?: return
        // One question at a time: a share waits for the answer to the last one.
        if (state.screen != Screen.Main || state.duplicates != null || state.removing) return
        incoming = null
        addFiles(read)
        if (!state.readOnly) select(Tab.Uploads)
    }

    /** Queues the files chosen in the picker into the current folder. [read] asks their providers. */
    fun addFiles(read: () -> List<PickedFile>) {
        // A real drive queues by writing the file; only the fake is told to.
        val fake = executor as? FakeUploadExecutor
        if (state.readOnly || (fake == null && login == null)) return
        val drive = state.drive
        val folder = state.folderId
        val mine = session0
        scope.launch {
            val files = withContext(io) { read() }
            // Signed out, on another drive or the folder deleted while the providers were answering.
            if (files.isEmpty() || session0 !== mine || state.screen != Screen.Main || state.drive != drive) return@launch
            if (folder != null && state.entries.none { it.id == folder }) return@launch
            resumePaused()
            if (fake != null) return@launch add(fake, folder, files.map { it.name to it.size })
            val there = state.entries.filter { it.parent == folder && !it.isFolder }.map { nameKey(it.name) }.toSet()
            val clashes = files.map { it.name }.filter { nameKey(it) in there }
            if (clashes.isEmpty()) return@launch sendPicked(files, folder, mine, Duplicate.KeepBoth)
            answer = { choice ->
                // Signed out or on another drive while the question was open.
                if (session0 === mine && state.drive == drive) sendPicked(files, folder, mine, choice)
            }
            set(state.copy(duplicates = clashes))
        }
    }

    private var answer: ((Duplicate) -> Unit)? = null

    /** One answer for every name that clashes. */
    fun answerDuplicates(choice: Duplicate) {
        val go = answer ?: return
        answer = null
        go(choice)
        set(state.copy(duplicates = null))
    }

    /** Files from the phone still being copied onto the drive: it does not leave meanwhile. */
    private var writing = 0

    private fun writes(work: suspend () -> Unit) {
        // The drive is leaving: what is written now would go with it.
        if (state.removing) return setCatalogError(true)
        writing++
        scope.launch {
            try {
                work()
            } finally {
                writing--
            }
        }
    }

    private fun sendPicked(files: List<PickedFile>, folder: Int?, mine: Any, choice: Duplicate) {
        writes send@{
            val back = takenBack()
            if (session0 !== mine) return@send
            if (!back) return@send setCatalogError(true)
            val inside = state.entries.filter { it.parent == folder }
            val taken = inside.map { nameKey(it.name) }.toMutableSet()
            val old = inside.filterNot { it.isFolder }.associateBy { nameKey(it.name) }.toMutableMap()
            val copied = attempt {
                // Asked once: the whole batch goes where it was picked for.
                val into = repository.destination()
                val drive = repository.openDrive
                val held = repository.held()
                // One that fails does not keep the rest from going.
                var broken: Exception? = null
                for (file in files) {
                    try {
                        val content = file.content ?: continue
                        // Removed once: a second file of that name in the batch is numbered.
                        val replaced = old.remove(nameKey(file.name))
                        if (replaced != null && choice == Duplicate.Skip) continue
                        val replacing = replaced?.id?.takeIf { choice == Duplicate.Replace }
                        // The old file stays until the new one is whole on the drive, so the new one is numbered.
                        val name = freeName(file.name, taken)
                        taken += nameKey(name)
                        // Copied whole while that leaves as much room again, so the original can go at once.
                        val descriptor = file.descriptor
                        if (descriptor != null && drive != null && file.size > room() / 2) {
                            val saved = SavedSend(drive, folder, name, file.size, file.source, replaces = replacing)
                            sendInParts(saved, into, open = descriptor)
                        } else {
                            content().use { into.add(folder, name, it) }
                            if (replacing != null) {
                                swap(held, replacing, folder, name)
                                taken -= nameKey(name)
                            }
                        }
                    } catch (cancelled: CancellationException) {
                        throw cancelled
                    } catch (failure: Exception) {
                        broken = failure
                    }
                }
                broken?.let { throw it }
            }
            if (session0 !== mine) return@send
            // One that did not copy, as when the phone is full, is said by the list's own error.
            change { copied.getOrThrow() }
            queue()
            onUploadAction(true)
        }
    }

    /** The file [old] goes to the recycle bin and [sent], now whole beside it, takes its name. */
    private fun swap(on: Repository, old: Int, parent: Int?, sent: String) {
        val there = on.entries.filter { it.parent == parent && !it.isFolder }
        // Gone or moved meanwhile, or the new one not listed: nothing is removed.
        val before = there.find { it.id == old } ?: return
        val new = there.find { it.name == sent && it.id != old } ?: return
        on.delete(old)
        on.move(new.id, parent, before.name)
    }

    private fun add(
        fake: FakeUploadExecutor,
        folder: Int?,
        files: List<Pair<String, Long>>,
        drive: Int? = state.drive?.id,
    ) {
        // Only the open drive's files are known here.
        val shown = if (onOpenDrive(drive)) state.entries.filter { it.parent == folder } else emptyList()
        val taken = shown.map { nameKey(it.name) }.toMutableSet()
        fake.uploads().filter { folderOf(it.id.toInt()) == folder && driveOf(it.id.toInt()) == drive }
            .forEach { taken += nameKey(it.name) }
        for ((wanted, size) in files) {
            val name = freeName(wanted, taken)
            taken += nameKey(name)
            fake.add(name, size, drive, folder)
        }
        queue({ true }) { onUploadAction(true) }
    }

    /** Queues the cancelled file again, from the start. */
    fun sendAgain() {
        val fake = executor as? FakeUploadExecutor ?: return
        val upload = state.cancelled ?: return
        set(state.copy(cancelled = null))
        add(fake, upload.folder, listOf(upload.name to upload.size), upload.drive)
    }

    /** The fake keeps its files in memory, so this stays on the caller's thread. */
    private fun invent(fake: FakeUploadExecutor): Int {
        val number = nextId++
        return fake.add("VID_$number.mp4", 310L * 1024 * 1024, state.drive?.id, state.folderId)
    }

    private fun job(id: Int) = executor.uploads().find { it.id.toInt() == id }

    /**
     * The executor reads and writes the disk: [act] on it and read the queue on [io], then show
     * what it holds. [then] runs if [act] changed something.
     */
    private fun queue(act: () -> Boolean = { false }, then: () -> Unit = {}) {
        scope.launch {
            val (changed, jobs) = withContext(io) { act() to executor.uploads() }
            // A signed-out app shows no queue.
            if (state.screen == Screen.Main) mirror(jobs)
            if (changed) then()
        }
    }

    private fun refresh() = queue()

    /** When each real upload was first seen sending, and what it had sent by then. */
    private val watched = mutableMapOf<Int, Pair<Long, Long>>()

    /** The queue as the executor has it: the screen keeps no list of its own. */
    private fun mirror(jobs: List<Queued>) {
        // A job that left the queue, or stopped sending, is timed afresh when it comes back.
        watched.keys.retainAll(jobs.filter { it.state == UploadState.SENDING }.map { it.id.toInt() }.toSet())
        val uploads = jobs.map {
            val id = it.id.toInt()
            val sent = it.bytesSent.toLong()
            val status = when (it.state) {
                UploadState.QUEUED -> UploadStatus.Queued
                UploadState.SENDING -> UploadStatus.Uploading
                UploadState.PAUSED, UploadState.PAUSING -> UploadStatus.Paused
                UploadState.CONFIRMED -> UploadStatus.Done
                UploadState.FAILED, UploadState.UNVERIFIED -> UploadStatus.Failed
            }
            // The bridge's record has no time sent: a real queue is timed from when it is first seen sending.
            val fake = executor as? FakeUploadExecutor
            var seconds = fake?.secondsOf(id) ?: 0
            var from = 0L
            if (fake == null && status == UploadStatus.Uploading) {
                val (since, before) = watched.getOrPut(id) { clock() to sent }
                seconds = ((clock() - since) / 1000).toInt()
                from = before
            }
            val unverified = it.state == UploadState.UNVERIFIED
            Upload(id, it.name, folderOf(id), it.size.toLong(), sent, status, seconds, driveOf(id), unverified, from = from)
        }
        var entries = state.entries
        if (login != null) {
            // The drive's own list has the finished file already; read it for what changed.
            val new = uploads.filter { it.status == UploadStatus.Done && listed.add(it.id) }
            if (new.isNotEmpty() && state.screen == Screen.Main) change()
        } else if (state.screen == Screen.Main) {
            for (done in uploads.filter { it.status == UploadStatus.Done && onOpenDrive(it.drive) && listed.add(it.id) }) {
                // It may have finished into a folder deleted since.
                if (done.folder != null && entries.none { it.id == done.folder }) continue
                // Apart from the repository's ids.
                entries = entries + Entry(10_000 + done.id, done.name, done.folder, false, done.size, LocalDate.now(), true, state.demo)
            }
        }
        val cancelId = state.cancelId?.takeIf { id -> uploads.any { it.id == id && it.status != UploadStatus.Done } }
        val all = uploads + sendRows()
        val new = state.copy(uploads = all, entries = entries, cancelId = cancelId?.takeIf { it >= 0 } ?: state.cancelId?.takeIf { it < 0 })
        if (new != state) set(new)
    }

    /** Pauses a running upload or resumes a paused one; a failed one has its own retry. */
    fun togglePause(id: Int) {
        if (id < 0) toggleSend(id) else toggleJob(id)
    }

    private fun toggleJob(id: Int) = queue(
        act@{
            if (!onScreen()) return@act false
            val job = job(id) ?: return@act false
            when (job.state) {
                UploadState.QUEUED, UploadState.SENDING -> executor.pause(job)
                UploadState.PAUSED, UploadState.PAUSING -> executor.resume(job)
                UploadState.FAILED, UploadState.CONFIRMED, UploadState.UNVERIFIED -> return@act false
            }
            true
        },
    ) { onUploadAction(false) }

    fun askCancel(id: Int) {
        if (state.uploads.any { it.id == id && it.status != UploadStatus.Done }) set(state.copy(cancelId = id))
    }

    fun keepUpload() = set(state.copy(cancelId = null))

    fun confirmCancel() {
        val upload = state.cancelling
        // shortcut: only the fake can queue a file again by name and size; offer it for the bridge
        // once it can reopen the source.
        set(state.copy(cancelId = null, cancelled = null))
        if (upload == null) return
        if (upload.inParts) return cancelSend(upload.id)
        val drive = state.drive
        val mine = session0
        cancel(listOf(upload)) {
            // On a real drive the cancelled file is deleted with it.
            if (login != null) change()
            // Signed out, on another drive or its folder deleted while the executor was at work.
            val there = session0 === mine && state.screen == Screen.Main && state.drive == drive &&
                (upload.folder == null || state.entries.any { it.id == upload.folder })
            if (there && executor is FakeUploadExecutor) set(state.copy(cancelled = upload))
        }
    }

    /** [removed] runs only if every one is gone: the executor keeps what has finished meanwhile. */
    private fun cancel(uploads: List<Upload>, removed: () -> Unit = {}) {
        if (uploads.isEmpty()) return
        if (!onScreen()) return reclaim()
        val ids = uploads.map { it.id }.toSet()
        cancelJobs(removed) { it.id.toInt() in ids }
    }

    /** Chosen from what the executor holds: the screen's list may be a step behind it. */
    private fun cancelJobs(removed: () -> Unit = {}, which: (Queued) -> Boolean) {
        var gone = false
        queue(
            {
                val jobs = executor.uploads().filter { it.state != UploadState.CONFIRMED && which(it) }
                jobs.forEach(executor::cancel)
                val ids = jobs.map { it.id }.toSet()
                gone = jobs.isNotEmpty() && executor.uploads().none { it.id in ids }
                jobs.isNotEmpty()
            },
        ) {
            if (gone) removed()
            onUploadAction(false)
        }
    }

    /** Demo: the app can no longer read the file it is sending, or the next one if none is queued. */
    fun loseAccess() {
        val fake = executor as? FakeUploadExecutor ?: return
        val current = state.current?.id
        val id = current ?: invent(fake)
        fake.fail(id.toULong())
        set(state.copy(tab = Tab.Uploads, cancelId = state.cancelling?.id?.takeIf { it != id }))
        if (current == null) onUploadAction(true)
        queue({ true }) { onUploadAction(false) }
    }

    private fun failed(id: Int) =
        state.uploads.find { it.id == id && it.status == UploadStatus.Failed && !it.unverified }

    /** Sends what an interrupted write left, or throws it away. */
    fun resolveUpload(id: Int, keep: Boolean) {
        if (state.uploads.none { it.id == id && it.unverified }) return
        if (!onScreen()) return reclaim()
        queue(
            act@{
                executor.resolve(job(id) ?: return@act false, keep)
                true
            },
        ) {
            if (login != null) change()
            onUploadAction(false)
        }
    }

    fun retryUpload(id: Int) {
        val upload = failed(id) ?: return
        if (!onScreen()) return reclaim()
        if (upload.inParts) {
            val saved = sending[id]?.saved ?: return
            if (saved.drive != repository.openDrive) return
            return send(id, repository.destination()) { sends.open(saved.source) }
        }
        queue(
            act@{
                executor.resume(job(id) ?: return@act false)
                true
            },
        ) { onUploadAction(false) }
    }

    /** Nothing of a failed upload is on the drive, so it goes without asking. */
    fun removeUpload(id: Int) {
        val upload = failed(id) ?: return
        if (upload.inParts) cancelSend(id) else cancel(listOf(upload))
    }

    /** The queue has nothing left: a notification that says otherwise is from before. */
    var onEmptyQueue: () -> Unit = {}

    /** A new process may find the notification of a queue it does not have. */
    fun reconcile() = queue({ notice(executor.uploads()).left == 0 }) { onEmptyQueue() }

    /** The app is visible again. The system does not restart the service: start it if it has work. */
    fun foregrounded() = queue({ notice(executor.uploads()).phase == Phase.Sending }) { onUploadAction(false) }

    /** Once a second: ages the QR code and looks at what the service has done. */
    fun tick() {
        if (state.screen == Screen.Qr && !state.qrExpired) set(state.copy(qrAge = state.qrAge + 1))
        if (state.resendWait > 0) set(state.copy(resendWait = state.resendWait - 1))
        state.playback?.queue?.expire(uptime())?.let { spent -> playback { it.copy(queue = spent, playing = false) } }
        if (state.screen != Screen.Main) return
        refresh()
        // shortcut: the rules are watched while the app's screens exist; a watcher of its own
        // would be needed if sends in parts ever ran under the service.
        if (sending.isNotEmpty()) {
            holdSends()
            resumeInterrupted()
        }
    }
}

/** "December", or "December 2026" when that is not this year. */
fun monthLabel(month: YearMonth, locale: Locale, thisYear: Int): String =
    DateTimeFormatter.ofPattern(if (month.year == thisYear) "LLLL" else "LLLL yyyy", locale).format(month)
        .replaceFirstChar { it.titlecase(locale) }

/** The plural quantity for a folder's item count: zero reads as many. */
fun itemsQuantity(count: Int) = if (count == 0) 2 else count

fun formatSize(bytes: Long, locale: Locale): String {
    val kb = bytes / 1024.0
    return when {
        bytes < 1024 -> String.format(locale, "%d B", bytes)
        kb < 1024 -> String.format(locale, "%.0f KB", kb)
        kb < 1024 * 1024 -> String.format(locale, "%.1f MB", kb / 1024)
        else -> String.format(locale, "%.1f GB", kb / 1024 / 1024)
    }
}
