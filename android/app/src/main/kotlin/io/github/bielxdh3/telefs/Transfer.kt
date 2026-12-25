package io.github.bielxdh3.telefs

import android.content.Context
import android.os.ParcelFileDescriptor
import androidx.core.content.FileProvider

fun interface FileExporter {
    suspend fun export(id: Int, dest: ParcelFileDescriptor)
}

object ExportHost {
    var exporter = FileExporter { _, _ -> }
}

class ShareProvider : FileProvider()

/** How long a shared copy stays for the app that received it to read. */
const val SHARE_KEPT_MS = 60 * 60 * 1000L

fun deleteShares(context: Context, olderThanMs: Long) {}
