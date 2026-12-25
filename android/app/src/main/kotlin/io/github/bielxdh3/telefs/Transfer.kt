package io.github.bielxdh3.telefs

import android.content.ActivityNotFoundException
import android.content.ClipData
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.ParcelFileDescriptor
import android.provider.DocumentsContract
import android.webkit.MimeTypeMap
import androidx.core.content.FileProvider
import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.util.UUID

/**
 * Writes the contents of the drive file [id] into [dest], which is open for writing. The bridge can
 * take its place with `export_file(id, LocalFile.Descriptor(dest.detachFd()))`; the caller's close
 * is then a no-op.
 */
fun interface FileExporter {
    suspend fun export(id: Int, dest: ParcelFileDescriptor)
}

object ExportHost {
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

/** Fills the document the system created. A failed copy does not leave a partial one. */
suspend fun saveDocument(context: Context, id: Int, document: Uri) {
    val resolver = context.contentResolver
    try {
        val dest = resolver.openFileDescriptor(document, "wt") ?: throw IOException("The document did not open")
        dest.use { ExportHost.exporter.export(id, it) }
    } catch (failure: Throwable) {
        val deleted = runCatching { DocumentsContract.deleteDocument(resolver, document) }.getOrDefault(false)
        // Not every provider deletes: then at least leave it empty.
        if (!deleted) runCatching { resolver.openFileDescriptor(document, "wt")?.close() }
        throw failure
    }
}

private fun shares(context: Context) = File(context.cacheDir, "shared")

/** A copy to share, in a folder of its own so that it keeps its name. */
suspend fun shareCopy(context: Context, id: Int, name: String): File {
    deleteShares(context, SHARE_KEPT_MS)
    val folder = File(shares(context), UUID.randomUUID().toString())
    try {
        if (!folder.mkdirs()) throw IOException("No folder for the copy")
        // Another device named the file: it must not reach out of the folder.
        val safe = name.replace('/', '_').takeUnless { it.isBlank() || it == "." || it == ".." } ?: "file"
        val copy = File(folder, safe)
        val mode = ParcelFileDescriptor.MODE_CREATE or ParcelFileDescriptor.MODE_WRITE_ONLY
        ParcelFileDescriptor.open(copy, mode).use { ExportHost.exporter.export(id, it) }
        return copy
    } catch (failure: Throwable) {
        folder.deleteRecursively()
        throw failure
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

// shortcut: copies go on the next share, app start or sign-out, not on a timer. A receiver that
// reads later than SHARE_KEPT_MS finds nothing.
fun deleteShares(context: Context, olderThanMs: Long) {
    val limit = System.currentTimeMillis() - olderThanMs
    shares(context).listFiles()?.filter { it.lastModified() <= limit }?.forEach { it.deleteRecursively() }
}
