package io.github.bielxdh3.telefs

import android.content.Context
import android.database.Cursor
import android.database.MatrixCursor
import android.os.CancellationSignal
import android.os.Handler
import android.os.HandlerThread
import android.os.ParcelFileDescriptor
import android.os.ProxyFileDescriptorCallback
import android.os.storage.StorageManager
import android.provider.DocumentsContract
import android.provider.DocumentsContract.Document as Columns
import android.provider.DocumentsContract.Root
import android.provider.DocumentsProvider
import android.system.ErrnoException
import android.system.OsConstants
import android.webkit.MimeTypeMap
import java.io.FileNotFoundException
import kotlinx.coroutines.runBlocking
import uniffi.telefs_android_bridge.Cancellation
import uniffi.telefs_android_bridge.OpenFile

private const val MOST_AT_ONCE = 1 shl 20

/**
 * The thread one open file is read on. Reads wait for Telegram, so each file has its own: a slow
 * one holds no other up, and none is on the main thread.
 */
internal fun documentReader() = HandlerThread("documents").apply { start() }

/** Shows the drives in the system's file picker. [DriveDocuments] decides what there is to show. */
class TeleFsDocumentsProvider : DocumentsProvider() {
    override fun onCreate() = true

    private fun documents(): DriveDocuments? {
        Backend.connect(context!!)
        return Backend.documents
    }

    private fun there() = documents() ?: throw FileNotFoundException("signed out")

    override fun queryRoots(projection: Array<out String>?): Cursor {
        val cursor = MatrixCursor(
            projection ?: arrayOf(Root.COLUMN_ROOT_ID, Root.COLUMN_DOCUMENT_ID, Root.COLUMN_TITLE, Root.COLUMN_SUMMARY, Root.COLUMN_FLAGS, Root.COLUMN_ICON),
        )
        for (root in documents()?.roots().orEmpty()) {
            cursor.newRow()
                .add(Root.COLUMN_ROOT_ID, root.id)
                .add(Root.COLUMN_DOCUMENT_ID, root.id)
                .add(Root.COLUMN_TITLE, "TeleFS")
                .add(Root.COLUMN_SUMMARY, root.name)
                .add(Root.COLUMN_FLAGS, Root.FLAG_SUPPORTS_IS_CHILD)
                .add(Root.COLUMN_ICON, R.mipmap.ic_launcher)
        }
        return cursor
    }

    override fun queryDocument(documentId: String, projection: Array<out String>?): Cursor =
        rows(projection, listOf(there().document(documentId)))

    override fun queryChildDocuments(
        parentDocumentId: String,
        projection: Array<out String>?,
        sortOrder: String?,
    ): Cursor = rows(projection, there().children(parentDocumentId))

    override fun isChildDocument(parentDocumentId: String, documentId: String) =
        documents()?.isChild(parentDocumentId, documentId) == true

    override fun openDocument(documentId: String, mode: String, signal: CancellationSignal?): ParcelFileDescriptor {
        if (mode != "r") throw FileNotFoundException("read only")
        val file = there().open(documentId)
        val storage = context!!.getSystemService(StorageManager::class.java)
        val thread = documentReader()
        var opened = false
        try {
            val reading = Reading(file, thread::quitSafely)
            val descriptor = storage.openProxyFileDescriptor(
                ParcelFileDescriptor.MODE_READ_ONLY,
                reading,
                Handler(thread.looper),
            )
            opened = true
            return descriptor
        } finally {
            if (!opened) thread.quitSafely()
        }
    }

    private class Reading(
        private val file: OpenFile,
        private val released: () -> Unit,
    ) : ProxyFileDescriptorCallback() {
        override fun onGetSize() = file.stat().size.toLong()

        override fun onRead(offset: Long, size: Int, data: ByteArray): Int {
            var done = 0
            try {
                Cancellation().use { cancel ->
                    while (done < size) {
                        val most = minOf(size - done, MOST_AT_ONCE).toUInt()
                        val bytes = runBlocking { file.readAt((offset + done).toULong(), most, cancel) }
                        if (bytes.isEmpty()) break
                        bytes.copyInto(data, done)
                        done += bytes.size
                    }
                }
            } catch (_: Exception) {
                throw ErrnoException("read", OsConstants.EIO)
            }
            return done
        }

        override fun onRelease() {
            file.closeFile()
            file.close()
            released()
        }
    }

    private fun rows(projection: Array<out String>?, documents: List<Document>): Cursor {
        val cursor = MatrixCursor(
            projection ?: arrayOf(Columns.COLUMN_DOCUMENT_ID, Columns.COLUMN_DISPLAY_NAME, Columns.COLUMN_MIME_TYPE, Columns.COLUMN_SIZE, Columns.COLUMN_LAST_MODIFIED, Columns.COLUMN_FLAGS),
        )
        for (document in documents) {
            val extension = document.name.substringAfterLast('.', "").lowercase()
            val type = when {
                document.folder -> Columns.MIME_TYPE_DIR
                else -> MimeTypeMap.getSingleton().getMimeTypeFromExtension(extension) ?: "application/octet-stream"
            }
            cursor.newRow()
                .add(Columns.COLUMN_DOCUMENT_ID, document.id)
                .add(Columns.COLUMN_DISPLAY_NAME, document.name)
                .add(Columns.COLUMN_MIME_TYPE, type)
                .add(Columns.COLUMN_SIZE, document.size.takeUnless { document.folder })
                .add(Columns.COLUMN_LAST_MODIFIED, document.modified.takeIf { it > 0 })
                .add(Columns.COLUMN_FLAGS, 0)
        }
        return cursor
    }

    companion object {
        /** The drives listed have changed: the picker asks again. */
        fun changed(context: Context) {
            val roots = DocumentsContract.buildRootsUri("${context.packageName}.documents")
            context.contentResolver.notifyChange(roots, null)
        }
    }
}
