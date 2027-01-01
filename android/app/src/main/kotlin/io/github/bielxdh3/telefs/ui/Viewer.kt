package io.github.bielxdh3.telefs.ui

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.pdf.PdfRenderer
import android.media.ExifInterface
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
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.staticCompositionLocalOf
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
import io.github.bielxdh3.telefs.AppState
import io.github.bielxdh3.telefs.FileNote
import io.github.bielxdh3.telefs.isImage
import io.github.bielxdh3.telefs.PLAYABLE
import io.github.bielxdh3.telefs.TEXT
import io.github.bielxdh3.telefs.R
import io.github.bielxdh3.telefs.formatSize
import io.github.bielxdh3.telefs.upright
import java.io.File
import java.util.zip.ZipFile
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/** The longest side a decoded picture or page may have: enough for a phone screen. */
private const val MAX_SIDE = 2048

/** The most ZIP entries listed: a hostile archive can name millions. */
private const val MAX_ENTRIES = 1000

/** The most of a text file that is shown. */
private const val MAX_TEXT = 256L * 1024

/** Where the viewer reads the file: the screen is given the model's, so a test says when a read is done. */
private val LocalReads = staticCompositionLocalOf<CoroutineDispatcher> { Dispatchers.IO }

@Composable
fun ViewerScreen(model: AppModel, copy: File, state: AppState = model.state, note: FileNote? = state.handOutNote) {
    // While the player's next file is on its way, the copy here is still the last one's.
    val pending = state.playback?.pending == true
    Column(Modifier.fillMaxSize()) {
        Row(Modifier.heightIn(min = 64.dp).padding(horizontal = 4.dp), verticalAlignment = Alignment.CenterVertically) {
            IconButton({ model.back() }) { Icon(Icons.back, stringResource(R.string.back)) }
            Text(if (pending) state.file?.name.orEmpty() else copy.name, Modifier.weight(1f).semantics { heading() }, style = MaterialTheme.typography.titleMedium)
            if (!pending && isImage(copy.name)) {
                IconButton({ model.putOnClipboard(copy) }) { Icon(Icons.copy, stringResource(R.string.copy_image)) }
            }
            if (!pending) IconButton({ model.openElsewhere(copy) }) { Icon(Icons.share, stringResource(R.string.open_elsewhere)) }
        }
        // The player says itself what it could not open.
        note?.takeIf { state.playback == null }?.let { FileNoteText(it) }
        Box(Modifier.weight(1f).fillMaxWidth()) {
            CompositionLocalProvider(LocalReads provides model.copies) {
                when (copy.extension.lowercase()) {
                    "pdf" -> Pdf(copy)
                    "zip" -> Zip(copy)
                    in TEXT -> Plain(copy)
                    in PLAYABLE -> Player(model, copy, state)
                    else -> Photo(copy)
                }
            }
        }
    }
}

/** Null while reading; a failure when the file cannot be shown. */
@Composable
private fun <T> read(key: Any, work: () -> T): Result<T>? {
    val on = LocalReads.current
    return produceState<Result<T>?>(null, key) { value = withContext(on) { runCatching(work) } }.value
}

@Composable
private fun Unreadable() = Text(stringResource(R.string.cannot_show), Modifier.padding(16.dp))

internal fun decodePhoto(file: File): Bitmap {
    val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
    BitmapFactory.decodeFile(file.path, bounds)
    var sample = 1
    while (maxOf(bounds.outWidth, bounds.outHeight) / sample > MAX_SIDE) sample *= 2
    val pixels = BitmapFactory.decodeFile(file.path, BitmapFactory.Options().apply { inSampleSize = sample })!!
    return upright(pixels, ExifInterface(file.path))
}

@Composable
private fun Photo(file: File) {
    val bitmap = read(file) { decodePhoto(file).asImageBitmap() } ?: return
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

/** The start of a text file, read as UTF-8. */
@Composable
private fun Plain(file: File) {
    val cut = remember(file) { file.length() > MAX_TEXT }
    val lines = read(file) {
        file.inputStream().use { input ->
            val start = ByteArray(minOf(file.length(), MAX_TEXT).toInt())
            var done = 0
            while (done < start.size) {
                val read = input.read(start, done, start.size - done)
                if (read < 0) break
                done += read
            }
            start.decodeToString(0, done).lines()
        }
    } ?: return
    lines.fold(
        { list ->
            SelectionContainer {
                LazyColumn(Modifier.fillMaxSize().padding(horizontal = 16.dp)) {
                    if (cut) item { Text(stringResource(R.string.text_cut), style = MaterialTheme.typography.labelLarge) }
                    items(list) { Text(it) }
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
