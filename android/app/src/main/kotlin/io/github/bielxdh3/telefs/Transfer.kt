package io.github.bielxdh3.telefs

import android.content.ActivityNotFoundException
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.ParcelFileDescriptor
import android.provider.DocumentsContract
import android.webkit.MimeTypeMap
import android.widget.Toast
import androidx.core.content.FileProvider
import java.io.File
import java.io.FileInputStream
import java.io.FileNotFoundException
import java.io.FileOutputStream
import java.io.IOException
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive

/**
 * Writes the contents of the drive file [id] into [dest], which is open for writing. The bridge can
 * take its place with `export_file(id, LocalFile.Descriptor(dest.detachFd()))`; the caller's close
 * is then a no-op.
 */
fun interface FileExporter {
    suspend fun export(id: Int, dest: ParcelFileDescriptor)
}

/** A drive and what writes its files: both stay, whichever drive is opened afterwards. */
class HeldDrive(val drive: String?, val exporter: FileExporter)

object ExportHost {
    /** Takes the drive open now. */
    var hold: () -> HeldDrive = { HeldDrive(openDrive(), exporter) }

    /** Names the drive whose files [exporter] writes now; null in the demonstration. */
    var openDrive: () -> String? = { null }

    /** The fake drive has no contents, so it writes a placeholder. */
    var exporter = FileExporter { id, dest ->
        FileOutputStream(dest.fileDescriptor).write("TeleFS demo file $id\n".toByteArray())
    }
}

/** Hands out the copies in cache/shared, for reading only. */
class ShareProvider : FileProvider() {
    override fun openFile(uri: Uri, mode: String): ParcelFileDescriptor? {
        if (mode != "r") throw SecurityException("Shared files are read-only")
        return super.openFile(uri, mode)
    }
}

/** How long a shared copy stays for the app that received it to read. */
const val SHARE_KEPT_MS = 60 * 60 * 1000L

private fun mimeType(name: String) =
    MimeTypeMap.getSingleton().getMimeTypeFromExtension(name.substringAfterLast('.', "").lowercase())
        ?: "application/octet-stream"

/** The system's "save as": it creates the document, so no storage permission is needed. */
fun createDocument(name: String) = Intent(Intent.ACTION_CREATE_DOCUMENT)
    .addCategory(Intent.CATEGORY_OPENABLE)
    .setType(mimeType(name))
    .putExtra(Intent.EXTRA_TITLE, name)

/** Whether an app is already chosen for files of this name. */
fun hasDefaultApp(context: Context, name: String): Boolean {
    val uri = Uri.Builder().scheme("content").authority("${context.packageName}.share").appendPath(name).build()
    val view = Intent(Intent.ACTION_VIEW).setDataAndType(uri, mimeType(name))
    val packages = context.packageManager
    val chosen = packages.resolveActivity(view, PackageManager.MATCH_DEFAULT_ONLY)?.activityInfo ?: return false
    // With none chosen, what resolves is Android's own chooser, which is not among the apps for it.
    return packages.queryIntentActivities(view, PackageManager.MATCH_DEFAULT_ONLY)
        .any { it.activityInfo.packageName == chosen.packageName && it.activityInfo.name == chosen.name }
}

/** Opens a saved file in the app the person picks for its kind. */
fun openDocument(context: Context, document: String, name: String) {
    val view = Intent(Intent.ACTION_VIEW)
        .setDataAndType(Uri.parse(document), mimeType(name))
        .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
    try {
        context.startActivity(view)
    } catch (_: ActivityNotFoundException) {
        Toast.makeText(context, R.string.download_no_app, Toast.LENGTH_LONG).show()
    }
}

/** Deletes [document] if it holds less than the [size] bytes of the file that was being saved into it. */
fun dropPartialDocument(context: Context, document: String, size: Long) {
    // Gone, or a provider that no longer lets the app in: nothing to do about either.
    runCatching {
        val uri = Uri.parse(document)
        val length = context.contentResolver.openFileDescriptor(uri, "r")?.use { it.statSize } ?: return
        if (length in 0 until size) DocumentsContract.deleteDocument(context.contentResolver, uri)
    }
}

/** The picked document already has something in it. */
class DocumentOccupied : IOException("The document is not empty")

/**
 * Fills the document the system created with the file [id] of the drive [from]. A failed copy does
 * not leave a partial one.
 */
suspend fun saveDocument(context: Context, id: Int, document: Uri, from: String? = null) =
    fillDocument(context, document) {
        // Ids are the drive's own: on another drive this one is some other file.
        val held = ExportHost.hold()
        if (from != null && from != held.drive) throw IOException("Another drive is open")
        held.exporter.export(id, it)
    }

/** Fills a document the system created with what [write] puts in it, or leaves nothing of it. */
suspend fun fillDocument(context: Context, document: Uri, write: suspend (ParcelFileDescriptor) -> Unit) {
    val resolver = context.contentResolver
    // "Save as" lets the user pick a file that exists: what is in it is never written over.
    val first = try {
        resolver.openFileDescriptor(document, "r")?.use { FileInputStream(it.fileDescriptor).read() }
    } catch (_: FileNotFoundException) {
        null // Nothing there to lose; opening it to write says whether it can be written.
    }
    if (first != null && first != -1) throw DocumentOccupied()
    // Outside the try: a document that does not open was not written to.
    val dest = resolver.openFileDescriptor(document, "wt") ?: throw IOException("The document did not open")
    try {
        dest.use { write(it) }
    } catch (failure: Throwable) {
        val deleted = runCatching { DocumentsContract.deleteDocument(resolver, document) }.getOrDefault(false)
        // Not every provider deletes: then at least leave it empty.
        if (!deleted) runCatching { resolver.openFileDescriptor(document, "wt")?.close() }
        throw failure
    }
}

private fun shares(context: Context) = File(context.cacheDir, "shared")

/** The end of the name of a folder whose copy is not finished. */
private const val PART = ".part"

/** The unfinished folders this process is writing; any other one was left by a process that died. */
private val writing: MutableSet<String> = ConcurrentHashMap.newKeySet()

/** The most a file name may take on the phone's file system, in UTF-8 bytes. */
private const val NAME_BYTES = 255

/** [name], cut between characters before its extension until the phone accepts it. */
private fun fitting(name: String): String {
    fun size(text: String) = text.toByteArray().size
    if (size(name) <= NAME_BYTES) return name
    val extension = name.substring(name.lastIndexOf('.').takeIf { it > 0 } ?: name.length)
        .takeIf { size(it) < NAME_BYTES / 2 }.orEmpty()
    var stem = name.dropLast(extension.length)
    while (size(stem) + size(extension) > NAME_BYTES) {
        stem = stem.substring(0, stem.offsetByCodePoints(stem.length, -1))
    }
    return stem + extension
}

/**
 * A copy to share, in a folder of its own so that it keeps its name. [held] is taken when it is asked for,
 * and has to be the drive [from] when that is known.
 */
suspend fun shareCopy(context: Context, id: Int, name: String, held: HeldDrive = ExportHost.hold(), from: String? = null): File {
    if (from != null && from != held.drive) throw IOException("Another drive is open")
    // Dropped before it began: nothing is fetched.
    currentCoroutineContext().ensureActive()
    deleteShares(context, SHARE_KEPT_MS)
    val id36 = UUID.randomUUID().toString()
    val folder = File(shares(context), id36 + PART)
    val done = File(shares(context), id36)
    writing += folder.name
    try {
        if (!folder.mkdirs()) throw IOException("No folder for the copy")
        // Another device named the file: it must not reach out of the folder.
        val safe = name.replace('/', '_').takeUnless { it.isBlank() || it == "." || it == ".." } ?: "file"
        val copy = File(folder, fitting(safe))
        val mode = ParcelFileDescriptor.MODE_CREATE or ParcelFileDescriptor.MODE_WRITE_ONLY
        ParcelFileDescriptor.open(copy, mode).use { held.exporter.export(id, it) }
        // A kept copy is read without suspending: one dropped meanwhile is found out here.
        currentCoroutineContext().ensureActive()
        // Signing out removes the folder under the export.
        if (!folder.renameTo(done)) throw IOException("The copy was removed while being made")
        // It is kept from when it is ready, however long it took.
        done.setLastModified(System.currentTimeMillis())
        return File(done, copy.name)
    } catch (failure: Throwable) {
        folder.deleteRecursively()
        throw failure
    } finally {
        writing -= folder.name
    }
}

/** Opens [copy] in the app for its kind, with a read grant for it and nothing else. */
fun viewCopy(context: Context, copy: File) {
    val uri = FileProvider.getUriForFile(context, "${context.packageName}.share", copy)
    val view = Intent(Intent.ACTION_VIEW)
        .setDataAndType(uri, mimeType(copy.name))
        .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK)
    try {
        context.startActivity(view)
    } catch (_: ActivityNotFoundException) {
        copy.parentFile?.deleteRecursively()
        Toast.makeText(context, R.string.download_no_app, Toast.LENGTH_LONG).show()
    }
}

/** Opens the system's share sheet with a read grant for [copy] and nothing else. */
fun sendCopy(context: Context, copy: File) {
    val uri = FileProvider.getUriForFile(context, "${context.packageName}.share", copy)
    val send = Intent(Intent.ACTION_SEND)
        .setType(mimeType(copy.name))
        .putExtra(Intent.EXTRA_STREAM, uri)
        .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
    // The chooser passes the grant on only for what is in the clip data.
    send.clipData = ClipData.newRawUri(null, uri)
    try {
        context.startActivity(Intent.createChooser(send, null))
    } catch (_: ActivityNotFoundException) {
        copy.parentFile?.deleteRecursively()
    }
}

/** Puts [copy] on the clipboard: the system grants the read to whoever pastes it. */
fun copyImage(context: Context, copy: File) {
    if (!copy.isFile) throw FileNotFoundException("The copy is gone")
    val uri = FileProvider.getUriForFile(context, "${context.packageName}.share", copy)
    // The hour there is to paste it starts now.
    copy.parentFile?.setLastModified(System.currentTimeMillis())
    val clip = ClipData(copy.name, arrayOf(mimeType(copy.name)), ClipData.Item(uri))
    context.getSystemService(ClipboardManager::class.java).setPrimaryClip(clip)
}

/** For when the copies go: a copied one could then only paste an error, and it still shows its name. */
fun clearCopiedImage(context: Context) {
    val clipboard = context.getSystemService(ClipboardManager::class.java)
    val copied = clipboard.primaryClip?.getItemAt(0)?.uri
    if (copied?.authority == "${context.packageName}.share") clipboard.clearPrimaryClip()
}

// shortcut: copies go on the next share or copy, app start or sign-out, not on a timer. A receiver
// that reads or pastes later than SHARE_KEPT_MS may find nothing.
fun deleteShares(context: Context, olderThanMs: Long) {
    val limit = System.currentTimeMillis() - olderThanMs
    shares(context).listFiles()?.filter {
        when {
            olderThanMs == 0L -> true
            it.name.endsWith(PART) -> it.name !in writing
            else -> it.lastModified() <= limit
        }
    }?.forEach { it.deleteRecursively() }
}
