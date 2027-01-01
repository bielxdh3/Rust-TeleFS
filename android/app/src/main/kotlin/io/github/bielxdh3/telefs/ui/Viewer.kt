package io.github.bielxdh3.telefs.ui

import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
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
import androidx.compose.material3.Slider
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.setValue
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.mutableStateOf
import androidx.compose.ui.viewinterop.AndroidView
import android.widget.VideoView
import kotlinx.coroutines.delay
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.PLAYABLE
import io.github.bielxdh3.telefs.TEXT
import io.github.bielxdh3.telefs.R
import io.github.bielxdh3.telefs.formatSize
import io.github.bielxdh3.telefs.upright
import java.io.File
import java.util.zip.ZipFile
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/** The longest side a decoded picture or page may have: enough for a phone screen. */
private const val MAX_SIDE = 2048

/** The most ZIP entries listed: a hostile archive can name millions. */
private const val MAX_ENTRIES = 1000

/** The most of a text file that is shown. */
private const val MAX_TEXT = 256L * 1024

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
                in TEXT -> Plain(copy)
                in PLAYABLE -> Player(copy)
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
private fun Unreadable() = Text(
    stringResource(R.string.cannot_show),
    Modifier.padding(16.dp).semantics { liveRegion = LiveRegionMode.Polite },
)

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
        ZipFile(file).use { zip ->
            zip.entries().asSequence().take(MAX_ENTRIES).map { it.name to it.size }.toList() to (zip.size() > MAX_ENTRIES)
        }
    } ?: return
    val locale = LocalConfiguration.current.locales[0]
    entries.fold(
        { (list, cut) ->
            if (list.isEmpty()) Note(stringResource(R.string.gallery_empty), Icons.folder)
            LazyColumn(Modifier.fillMaxSize()) {
                if (cut) {
                    item { Text(stringResource(R.string.text_cut), Modifier.padding(16.dp, 8.dp), style = MaterialTheme.typography.labelLarge) }
                }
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

/** The platform's player, for video and audio alike: a song just has nothing to show. */
@Composable
private fun Player(file: File) {
    var view by remember { mutableStateOf<VideoView?>(null) }
    var playing by remember(file) { mutableStateOf(false) }
    var failed by remember(file) { mutableStateOf(false) }
    // Saved: turning the phone recreates the screen.
    var position by rememberSaveable(file.path) { mutableStateOf(0) }
    var length by remember(file) { mutableStateOf(0) }
    LaunchedEffect(playing) {
        while (playing) {
            position = view?.currentPosition ?: 0
            delay(500)
        }
    }
    // leaving the app releases the video surface; the file reopens stopped, at the start
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    DisposableEffect(lifecycle, file) {
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_STOP) {
                // a player still preparing has no duration and no place worth keeping
                view?.takeIf { it.duration > 0 }?.let { position = it.currentPosition }
                view?.pause()
                playing = false
            }
        }
        lifecycle.addObserver(observer)
        onDispose { lifecycle.removeObserver(observer) }
    }
    if (failed) return Unreadable()
    Column(Modifier.fillMaxSize()) {
        Box(Modifier.weight(1f).fillMaxWidth().background(Color.Black), contentAlignment = Alignment.Center) {
            AndroidView({ context ->
                VideoView(context).apply {
                    setOnPreparedListener {
                        length = it.duration.coerceAtLeast(0)
                        if (position > 0) seekTo(position)
                    }
                    setOnCompletionListener { playing = false }
                    setOnErrorListener { _, _, _ ->
                        failed = true
                        true
                    }
                    setVideoPath(file.path)
                    view = this
                }
            // The screen timing out would stop what is playing.
            }, update = { it.keepScreenOn = playing }, onRelease = { it.stopPlayback() })
        }
        Row(Modifier.padding(horizontal = 4.dp), verticalAlignment = Alignment.CenterVertically) {
            IconButton({
                playing = !playing
                if (playing) view?.start() else view?.pause()
            }) {
                Icon(
                    if (playing) Icons.pause else Icons.play,
                    stringResource(if (playing) R.string.pause_media else R.string.play_media),
                )
            }
            val seek = stringResource(R.string.seek_media)
            Slider(
                position.toFloat(),
                {
                    position = it.toInt()
                    view?.seekTo(position)
                },
                Modifier.weight(1f).padding(end = 12.dp).semantics { contentDescription = seek },
                valueRange = 0f..length.coerceAtLeast(1).toFloat(),
            )
        }
    }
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
