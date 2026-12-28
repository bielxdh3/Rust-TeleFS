package io.github.bielxdh3.telefs.ui

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.pdf.PdfRenderer
import android.os.ParcelFileDescriptor
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.R
import io.github.bielxdh3.telefs.formatSize
import java.io.File
import java.util.zip.ZipFile
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/** The longest side a decoded picture or page may have: enough for a phone screen. */
private const val MAX_SIDE = 2048

/** The most ZIP entries listed: a hostile archive can name millions. */
private const val MAX_ENTRIES = 1000

@Composable
fun ViewerScreen(model: AppModel, copy: File) {
    Column(Modifier.fillMaxSize()) {
        Row(Modifier.heightIn(min = 64.dp).padding(horizontal = 4.dp), verticalAlignment = Alignment.CenterVertically) {
            IconButton({ model.back() }) { Icon(Icons.back, stringResource(R.string.back)) }
            Text(copy.name, Modifier.weight(1f).semantics { heading() }, style = MaterialTheme.typography.titleMedium)
            IconButton({ model.onShareReady(copy) }) { Icon(Icons.share, stringResource(R.string.open_elsewhere)) }
        }
        Box(Modifier.weight(1f).fillMaxWidth()) {
            when (copy.extension.lowercase()) {
                "pdf" -> Pdf(copy)
                "zip" -> Zip(copy)
                else -> Photo(copy)
            }
        }
    }
}

/** Null while reading; a failure when the file cannot be shown. */
@Composable
private fun <T> read(key: Any, work: () -> T): Result<T>? =
    produceState<Result<T>?>(null, key) { value = withContext(Dispatchers.IO) { runCatching(work) } }.value

@Composable
private fun Unreadable() = Text(stringResource(R.string.cannot_show), Modifier.padding(16.dp))

@Composable
private fun Photo(file: File) {
    val bitmap = read(file) {
        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeFile(file.path, bounds)
        var sample = 1
        while (maxOf(bounds.outWidth, bounds.outHeight) / sample > MAX_SIDE) sample *= 2
        BitmapFactory.decodeFile(file.path, BitmapFactory.Options().apply { inSampleSize = sample })!!.asImageBitmap()
    } ?: return
    bitmap.fold(
        { Image(it, file.name, Modifier.fillMaxSize(), contentScale = ContentScale.Fit) },
        { Unreadable() },
    )
}

@Composable
private fun Zip(file: File) {
    val entries = read(file) {
        ZipFile(file).use { zip -> zip.entries().asSequence().take(MAX_ENTRIES).map { it.name to it.size }.toList() }
    } ?: return
    val locale = LocalConfiguration.current.locales[0]
    entries.fold(
        { list ->
            LazyColumn(Modifier.fillMaxSize()) {
                items(list) { (name, size) ->
                    Column(Modifier.fillMaxWidth().semantics(mergeDescendants = true) {}.padding(16.dp, 8.dp)) {
                        Text(name)
                        if (size >= 0) Text(formatSize(size, locale), style = MaterialTheme.typography.bodySmall)
                    }
                    HorizontalDivider()
                }
            }
        },
        { Unreadable() },
    )
}

/** The renderer allows one open page at a time, and none after it is closed. */
private class Pages(file: File) {
    private val renderer =
        PdfRenderer(ParcelFileDescriptor.open(file, ParcelFileDescriptor.MODE_READ_ONLY))
    private var closed = false
    val count = renderer.pageCount

    @Synchronized
    fun render(index: Int): Bitmap? {
        if (closed) return null
        renderer.openPage(index).use { page ->
            val width = minOf(MAX_SIDE, page.width * 2)
            val height = (width.toLong() * page.height / page.width).toInt().coerceIn(1, MAX_SIDE * 2)
            val bitmap = Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888)
            bitmap.eraseColor(android.graphics.Color.WHITE)
            page.render(bitmap, null, null, PdfRenderer.Page.RENDER_MODE_FOR_DISPLAY)
            return bitmap
        }
    }

    @Synchronized
    fun close() {
        closed = true
        renderer.close()
    }
}

@Composable
private fun Pdf(file: File) {
    val opened = remember(file) { runCatching { Pages(file) } }
    DisposableEffect(opened) { onDispose { opened.getOrNull()?.close() } }
    val pages = opened.getOrNull() ?: return Unreadable()
    LazyColumn(Modifier.fillMaxSize()) {
        items(pages.count) { index ->
            val page = read(index) { pages.render(index)!!.asImageBitmap() }
            val bitmap = page?.getOrNull()
            if (bitmap != null) {
                Image(
                    bitmap,
                    stringResource(R.string.page_number, index + 1),
                    Modifier.fillMaxWidth().padding(bottom = 8.dp),
                    contentScale = ContentScale.FillWidth,
                )
            } else {
                Box(Modifier.fillMaxWidth().aspectRatio(0.7f).background(Color.White)) {
                    if (page != null) Unreadable()
                }
            }
        }
    }
}
