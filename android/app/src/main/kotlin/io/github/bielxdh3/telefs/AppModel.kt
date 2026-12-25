package io.github.bielxdh3.telefs

import java.time.LocalDate
import java.time.YearMonth
import java.time.format.DateTimeFormatter
import java.util.Locale

enum class Screen { Qr, Phone, Code, Password, Drives, DrivePassword, Main }

enum class Tab { Files, Uploads, Settings }

enum class SignInError { PhoneEmpty, PhoneInvalid, CodeWrong, PasswordEmpty, DrivePasswordWrong }

enum class UploadStatus { Queued, Uploading, Paused, Failed, Done }

data class Drive(val id: Int, val name: String, val encrypted: Boolean = false)

enum class FileKind { Image, Pdf, Sheet, Video, Other }

enum class FileNote { Shared, Downloaded }

/** How long the sign-in QR code lasts, in seconds. */
const val QR_SECONDS = 60

fun fileKind(name: String) = when (name.substringAfterLast('.', "").lowercase()) {
    "jpg", "jpeg", "png" -> FileKind.Image
    "pdf" -> FileKind.Pdf
    "xls", "xlsx" -> FileKind.Sheet
    "mp4" -> FileKind.Video
    else -> FileKind.Other
}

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
)

// The part size and the drawing limit of the phone profile.
private const val PART = 8L * 1024 * 1024
private const val MAX_MARKS = 40
private const val BYTES_PER_TICK = 6_700_000L
private const val SAMPLE_SECONDS = 5

data class Upload(
    val id: Int,
    val name: String,
    val folder: Int?,
    val size: Long,
    val sent: Long,
    val status: UploadStatus = UploadStatus.Queued,
    val seconds: Int = 0,
) {
    val parts get() = ((size + PART - 1) / PART).toInt()
    val partsSent get() = if (sent >= size) parts else (sent / PART).toInt()
    val marks get() = parts.coerceIn(1, MAX_MARKS)
    val percent get() = (sent * 100 / size).toInt()

    /** Null until there is enough of a sample to estimate from. */
    fun secondsLeft(): Long? =
        if (seconds < SAMPLE_SECONDS) null else (size - sent) / (sent / seconds).coerceAtLeast(1) + 1
}

data class AppState(
    val screen: Screen = Screen.Qr,
    val error: SignInError? = null,
    val drives: List<Drive> = emptyList(),
    val drive: Drive? = null,
    val tab: Tab = Tab.Files,
    val entries: List<Entry> = emptyList(),
    val folderId: Int? = null,
    val query: String = "",
    val byName: Boolean = false,
    val offline: Boolean = false,
    val uploads: List<Upload> = emptyList(),
    val cancelId: Int? = null,
    val qrAge: Int = 0,
    val connectionFailed: Boolean = false,
    val catalogError: Boolean = false,
    val fileId: Int? = null,
    val fileNote: FileNote? = null,
    val deletingFolder: Boolean = false,
) {
    val folder get() = entries.find { it.id == folderId }

    val file get() = entries.find { it.id == fileId }

    val qrExpired get() = qrAge >= QR_SECONDS

    /** The upload the queue is on; a paused one holds the queue. */
    val current get() = uploads.find { it.status != UploadStatus.Done && it.status != UploadStatus.Failed }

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

    /** Folders first; the search only looks in the current folder. */
    fun visible(): List<Entry> {
        val order = if (byName) {
            compareBy<Entry> { it.name.lowercase() }
        } else {
            compareByDescending { it.modified }
        }
        return entries.filter { it.parent == folderId && it.name.contains(query.trim(), ignoreCase = true) }
            .sortedWith(compareByDescending<Entry> { it.isFolder }.then(order))
    }
}

class AppModel(private val repository: FakeRepository = FakeRepository()) {
    var state = AppState()
        private set

    var onChange: (AppState) -> Unit = {}

    private var nextId = 1000

    private fun set(new: AppState) {
        state = new
        onChange(new)
    }

    private fun show(screen: Screen) = set(state.copy(screen = screen, error = null, qrAge = 0))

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
        if (!state.offline) set(state.copy(connectionFailed = false))
    }

    fun sendCode(phone: String) {
        val digits = phone.count { it.isDigit() }
        when {
            phone.isBlank() -> fail(SignInError.PhoneEmpty)
            digits !in 8..15 -> fail(SignInError.PhoneInvalid)
            else -> show(Screen.Code)
        }
    }

    fun submitCode(code: String) =
        if (code == FakeRepository.CODE) show(Screen.Password) else fail(SignInError.CodeWrong)

    fun submitPassword(password: String) =
        if (password.isEmpty()) fail(SignInError.PasswordEmpty) else signedIn()

    private fun signedIn() = set(
        if (state.offline) {
            state.copy(connectionFailed = true, error = null)
        } else {
            state.copy(screen = Screen.Drives, error = null, drives = repository.drives)
        },
    )

    fun createDrive() = set(state.copy(drives = state.drives + Drive(nextId++, "TeleFS")))

    fun openDrive(id: Int) {
        val drive = state.drives.find { it.id == id } ?: return
        if (drive.encrypted) {
            set(state.copy(screen = Screen.DrivePassword, drive = drive, error = null))
        } else {
            enter(drive)
        }
    }

    fun unlockDrive(password: String) {
        val drive = state.drive ?: return
        when {
            password.isEmpty() -> fail(SignInError.PasswordEmpty)
            password != FakeRepository.DRIVE_PASSWORD -> fail(SignInError.DrivePasswordWrong)
            else -> enter(drive)
        }
    }

    private fun enter(drive: Drive) = set(
        state.copy(
            screen = Screen.Main, drive = drive, error = null, tab = Tab.Files, entries = repository.entries,
            folderId = null, fileId = null, query = "",
        ),
    )

    fun openFile(id: Int) = set(state.copy(fileId = id, fileNote = null))

    fun share() = set(state.copy(fileNote = FileNote.Shared))

    /** Keeps the open file on the phone; there is nothing to fetch while offline. */
    fun download() {
        val id = state.file?.id ?: return
        if (state.offline) return
        val entries = state.entries.map { if (it.id == id) it.copy(onPhone = true) else it }
        set(state.copy(entries = entries, fileNote = FileNote.Downloaded))
    }

    fun setCatalogError(failing: Boolean) = set(state.copy(catalogError = failing))

    fun retryCatalog() = setCatalogError(false)

    fun askDeleteFolder() {
        if (state.folder != null) set(state.copy(deletingFolder = true))
    }

    fun keepFolder() = set(state.copy(deletingFolder = false))

    /** Removes the open folder, what is inside it and the uploads heading there. */
    fun deleteFolder() {
        val folder = state.folder ?: return
        val gone = mutableSetOf(folder.id)
        do {
            val inside = state.entries.filter { it.parent in gone && it.id !in gone }.map { it.id }
            gone += inside
        } while (inside.isNotEmpty())
        set(
            state.copy(
                entries = state.entries.filterNot { it.id in gone },
                uploads = state.uploads.filterNot { it.folder in gone },
                folderId = folder.parent,
                query = "",
                deletingFolder = false,
                cancelId = null,
            ),
        )
    }

    fun signOut() = set(AppState(offline = state.offline))

    fun select(tab: Tab) = set(state.copy(tab = tab))

    fun open(folderId: Int) = set(state.copy(folderId = folderId, query = ""))

    fun search(query: String) = set(state.copy(query = query))

    fun toggleSort() = set(state.copy(byName = !state.byName))

    fun setOffline(offline: Boolean) = set(state.copy(offline = offline))

    /** True while back has somewhere to go inside the app. */
    val canGoBack: Boolean
        get() = state.connectionFailed || when (state.screen) {
            Screen.Qr, Screen.Drives -> false
            Screen.Main -> state.tab != Tab.Files || state.folderId != null || state.fileId != null
            else -> true
        }

    fun back(): Boolean {
        if (!canGoBack) return false
        when {
            state.connectionFailed -> set(state.copy(connectionFailed = false))
            state.screen == Screen.DrivePassword -> show(Screen.Drives)
            state.screen == Screen.Phone -> show(Screen.Qr)
            state.screen != Screen.Main -> show(Screen.Phone)
            state.tab != Tab.Files -> select(Tab.Files)
            state.fileId != null -> set(state.copy(fileId = null, fileNote = null))
            else -> set(state.copy(folderId = state.folder?.parent, query = ""))
        }
        return true
    }

    /** Queues an invented video for the current folder. */
    fun addUpload() {
        val id = nextId++
        val upload = Upload(id, "VID_$id.mp4", state.folderId, 310L * 1024 * 1024, 0)
        set(state.copy(uploads = state.uploads + upload))
    }

    private fun update(id: Int, change: (Upload) -> Upload) =
        set(state.copy(uploads = state.uploads.map { if (it.id == id) change(it) else it }))

    fun togglePause(id: Int) = update(id) {
        when (it.status) {
            UploadStatus.Done, UploadStatus.Failed -> it
            UploadStatus.Paused -> it.copy(status = UploadStatus.Queued)
            else -> it.copy(status = UploadStatus.Paused)
        }
    }

    fun askCancel(id: Int) {
        if (state.uploads.any { it.id == id && it.status != UploadStatus.Done }) set(state.copy(cancelId = id))
    }

    fun keepUpload() = set(state.copy(cancelId = null))

    fun confirmCancel() {
        val id = state.cancelling?.id
        set(state.copy(uploads = state.uploads.filterNot { it.id == id }, cancelId = null))
    }

    /** Demo: the app can no longer read the file it is sending, or the next one if none is queued. */
    fun loseAccess() {
        if (state.current == null) addUpload()
        val id = state.current?.id ?: return
        update(id) { it.copy(status = UploadStatus.Failed) }
        set(state.copy(tab = Tab.Uploads, cancelId = state.cancelling?.id?.takeIf { it != id }))
    }

    private fun failed(id: Int) = state.uploads.any { it.id == id && it.status == UploadStatus.Failed }

    fun retryUpload(id: Int) {
        if (failed(id)) update(id) { it.copy(status = UploadStatus.Queued) }
    }

    /** Nothing of a failed upload is on the drive, so it goes without asking. */
    fun removeUpload(id: Int) {
        if (failed(id)) set(state.copy(uploads = state.uploads.filterNot { it.id == id }))
    }

    /** One second of the fake transfer. */
    fun tick() {
        if (state.screen == Screen.Qr && !state.qrExpired) set(state.copy(qrAge = state.qrAge + 1))
        val upload = state.current ?: return
        if (state.offline || upload.status == UploadStatus.Paused) return
        val sent = (upload.sent + BYTES_PER_TICK).coerceAtMost(upload.size)
        val done = sent == upload.size
        update(upload.id) {
            it.copy(sent = sent, seconds = it.seconds + 1, status = if (done) UploadStatus.Done else UploadStatus.Uploading)
        }
        if (done) {
            val entry = Entry(upload.id, upload.name, upload.folder, false, upload.size, LocalDate.now(), true)
            set(state.copy(entries = state.entries + entry, cancelId = state.cancelling?.id))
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
        kb < 1024 -> String.format(locale, "%.0f KB", kb)
        kb < 1024 * 1024 -> String.format(locale, "%.1f MB", kb / 1024)
        else -> String.format(locale, "%.1f GB", kb / 1024 / 1024)
    }
}
