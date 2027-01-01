package io.github.bielxdh3.telefs.ui

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.progressBarRangeInfo
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.unit.sp
import androidx.compose.ui.unit.dp
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.AppState
import io.github.bielxdh3.telefs.Download
import io.github.bielxdh3.telefs.DownloadStatus
import io.github.bielxdh3.telefs.R
import io.github.bielxdh3.telefs.Upload
import io.github.bielxdh3.telefs.UploadStatus
import io.github.bielxdh3.telefs.formatSize

@Composable
private fun status(upload: Upload, offline: Boolean, demo: Boolean) = stringResource(
    when {
        upload.status == UploadStatus.Done -> if (demo) R.string.demo_not_sent else R.string.status_done
        upload.status == UploadStatus.Paused -> R.string.status_paused
        offline -> R.string.status_waiting
        upload.status == UploadStatus.Uploading -> if (demo) R.string.demo_uploading else R.string.status_uploading
        else -> R.string.status_queued
    },
)

@Composable
fun UploadsScreen(model: AppModel, state: AppState) {
    val locale = LocalConfiguration.current.locales[0]
    val current = state.current
    val failed = state.uploads.filter { it.status == UploadStatus.Failed }
    val queued = state.uploads.filter {
        it.status != UploadStatus.Failed && it.status != UploadStatus.Done && it.id != current?.id
    }
    val done = state.uploads.filter { it.status == UploadStatus.Done }

    val narrow = narrowScreen(LocalConfiguration.current.screenWidthDp, LocalDensity.current.fontScale)

    // Only what is near the screen is drawn: a queue can hold thousands of files.
    LazyColumn(Modifier.fillMaxSize()) {
        item {
            Title(stringResource(R.string.tab_uploads), Modifier.padding(16.dp))
            OfflineBanner(state.offline)
            if (state.cancelled != null) Cancelled(model)
            if (state.uploads.isEmpty() && state.downloads.isEmpty()) Note(stringResource(R.string.uploads_empty), Icons.upload)
            if (current != null) Current(model, state, current)
        }
        items(failed, key = { it.id }) { upload ->
            if (upload.unverified) Unverified(model, upload) else Failed(model, upload, state.demo)
        }
        if (queued.isNotEmpty()) item { Section(stringResource(R.string.up_next)) }
        items(queued, key = { it.id }) { upload ->
            val detail = "${formatSize(upload.size, locale)} · ${status(upload, state.offline, state.demo)}"
            ListRow(upload.name, detail, null, { Thumbnail(upload.id, upload.name, state.demo, load = false) }, below = narrow) {
                val paused = upload.status == UploadStatus.Paused
                IconButton({ model.togglePause(upload.id) }) {
                    Icon(
                        if (paused) Icons.play else Icons.pause,
                        "${stringResource(if (paused) R.string.resume else R.string.pause)}: ${upload.name}",
                    )
                }
                IconButton({ model.askCancel(upload.id) }) {
                    Icon(Icons.close, stringResource(R.string.cancel_named, upload.name))
                }
            }
        }
        if (done.isNotEmpty()) item { Section(stringResource(if (state.demo) R.string.demo_finished else R.string.completed)) }
        items(done, key = { it.id }) { upload ->
            ListRow(upload.name, "${formatSize(upload.size, locale)} · ${status(upload, state.offline, state.demo)}", null, { Thumbnail(upload.id, upload.name, state.demo, load = false) })
        }
        if (state.downloads.isNotEmpty()) item { Section(stringResource(R.string.downloads_title)) }
        items(state.downloads.asReversed()) { download -> DownloadRow(model, download, narrow) }
    }

    state.cancelling?.let { upload ->
        AlertDialog(
            onDismissRequest = model::keepUpload,
            shape = RoundedCornerShape(16.dp),
            title = { Text(stringResource(R.string.cancel_title)) },
            text = { Text(stringResource(R.string.cancel_text, upload.name)) },
            confirmButton = {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    MainButton(stringResource(R.string.cancel_keep), model::keepUpload)
                    OutlinedButton(
                        model::confirmCancel,
                        Modifier.fillMaxWidth().heightIn(min = 48.dp),
                        shape = RoundedCornerShape(8.dp),
                        border = BorderStroke(1.dp, MaterialTheme.colorScheme.error),
                        colors = ButtonDefaults.outlinedButtonColors(contentColor = MaterialTheme.colorScheme.error),
                    ) { Text(stringResource(R.string.cancel_confirm)) }
                }
            },
        )
    }
}

@Composable
private fun DownloadRow(model: AppModel, download: Download, narrow: Boolean) {
    val locale = LocalConfiguration.current.locales[0]
    val percent = if (download.size == 0L) 100 else download.done * 100 / download.size
    val state = when (download.status) {
        DownloadStatus.Active -> "$percent%"
        DownloadStatus.Paused -> "$percent% · ${stringResource(R.string.download_paused)}"
        DownloadStatus.Failed -> stringResource(R.string.download_failed)
        DownloadStatus.Done -> null
    }
    val detail = listOfNotNull(formatSize(download.size, locale), state).joinToString(" · ")
    ListRow(download.name, detail, null, { RowIcon(Icons.folder) }, below = narrow) {
        when (download.status) {
            DownloadStatus.Active, DownloadStatus.Paused -> {
                val paused = download.status == DownloadStatus.Paused
                IconButton({ model.toggleDownload(download.key) }) {
                    Icon(
                        if (paused) Icons.play else Icons.pause,
                        "${stringResource(if (paused) R.string.resume else R.string.pause)}: ${download.name}",
                    )
                }
                IconButton({ model.cancelDownload(download.key) }) {
                    Icon(Icons.close, stringResource(R.string.cancel_download_named, download.name))
                }
            }
            DownloadStatus.Done -> {
                val open = stringResource(R.string.open_named, download.name)
                TextButton({ model.openDownload(download.key) }, Modifier.semantics { contentDescription = open }) {
                    Text(stringResource(R.string.download_open))
                }
            }
            DownloadStatus.Failed -> IconButton({ model.cancelDownload(download.key) }) {
                Icon(Icons.close, stringResource(R.string.remove_download_named, download.name))
            }
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun Current(model: AppModel, state: AppState, upload: Upload) {
    val locale = LocalConfiguration.current.locales[0]
    // Another drive's folders are not known here, so its name stands for the place.
    val other = state.drives.find { it.id == upload.drive && it.id != state.drive?.id }
    val folder = other?.name
        ?: state.entries.find { it.id == upload.folder }?.name ?: stringResource(R.string.my_drive)
    val muted = MaterialTheme.colorScheme.onSurfaceVariant
    Column(Modifier.fillMaxWidth().padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Text(upload.name, style = MaterialTheme.typography.titleMedium)
        Text(stringResource(R.string.to_folder, folder), color = muted, style = MaterialTheme.typography.bodySmall)
        // The sign small and muted beside the large number; still one text to read.
        val percent = stringResource(R.string.percent, upload.percent)
        val sign = SpanStyle(fontSize = 18.sp, color = muted)
        Text(
            buildAnnotatedString {
                append(percent)
                addStyle(sign, percent.indexOf('%'), percent.indexOf('%') + 1)
            },
            style = MaterialTheme.typography.displaySmall,
        )
        Marks(upload)
        FlowRow(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
            Text(pluralStringResource(R.plurals.parts, upload.parts, upload.partsSent, upload.parts), color = muted)
            Text(
                stringResource(R.string.bytes_of, formatSize(upload.sent, locale), formatSize(upload.size, locale)),
                color = muted,
            )
        }
        FlowRow(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
            // Announced when it changes; the numbers around it are not.
            Text(status(upload, state.offline, state.demo), Modifier.semantics { liveRegion = LiveRegionMode.Polite })
            val speed = upload.speed()
            if (speed != null && upload.status == UploadStatus.Uploading && !state.offline) {
                Text(stringResource(R.string.speed, formatSize(speed, locale)), color = muted)
            }
        }
        // They share the width, and wrap so no word breaks at large text sizes.
        FlowRow(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            val paused = upload.status == UploadStatus.Paused
            Action(
                if (paused) Icons.play else Icons.pause,
                stringResource(if (paused) R.string.resume else R.string.pause),
                Modifier.weight(1f),
            ) {
                model.togglePause(upload.id)
            }
            Action(Icons.close, stringResource(R.string.cancel), Modifier.weight(1f)) { model.askCancel(upload.id) }
        }
    }
    HorizontalDivider()
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun Cancelled(model: AppModel) {
    FlowRow(Modifier.fillMaxWidth().padding(horizontal = 16.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        Text(
            stringResource(R.string.upload_cancelled),
            Modifier.align(Alignment.CenterVertically).semantics { liveRegion = LiveRegionMode.Polite },
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        LinkButton(stringResource(R.string.send_again), model::sendAgain)
    }
}

/** A file whose writing was interrupted: it may be incomplete. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun Unverified(model: AppModel, upload: Upload) {
    var discarding by remember(upload.id) { mutableStateOf(false) }
    Column(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp)) {
        Text(upload.name, style = MaterialTheme.typography.titleMedium)
        Text(
            stringResource(R.string.upload_unverified),
            Modifier.semantics { liveRegion = LiveRegionMode.Polite },
            color = MaterialTheme.colorScheme.error,
            style = MaterialTheme.typography.bodySmall,
        )
        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Action(Icons.upload, stringResource(R.string.upload_keep), Modifier) { model.resolveUpload(upload.id, true) }
            Action(Icons.close, stringResource(R.string.upload_discard), Modifier) { discarding = true }
        }
    }
    if (discarding) {
        AlertDialog(
            onDismissRequest = { discarding = false },
            shape = RoundedCornerShape(16.dp),
            title = { Text(stringResource(R.string.upload_discard_title)) },
            text = { Text(stringResource(R.string.upload_discard_text, upload.name)) },
            confirmButton = {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    MainButton(stringResource(R.string.cancel_keep), { discarding = false })
                    OutlineButton(
                        stringResource(R.string.upload_discard),
                        {
                            discarding = false
                            model.resolveUpload(upload.id, false)
                        },
                        MaterialTheme.colorScheme.error,
                    )
                }
            },
        )
    }
}

/** An upload that stopped for good, with the reason and the two ways out. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun Failed(model: AppModel, upload: Upload, demo: Boolean) {
    val retry = stringResource(R.string.retry_named, upload.name)
    val remove = stringResource(R.string.remove_named, upload.name)
    Column(Modifier.fillMaxWidth().padding(bottom = 8.dp)) {
        Row(
            Modifier.fillMaxWidth().semantics(mergeDescendants = true) { liveRegion = LiveRegionMode.Polite }
                .heightIn(min = 60.dp).padding(horizontal = 16.dp, vertical = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            Box(Modifier.size(40.dp), contentAlignment = Alignment.Center) { Thumbnail(upload.id, upload.name, demo, load = false) }
            Column(Modifier.weight(1f)) {
                Text(upload.name, style = MaterialTheme.typography.titleMedium)
                Text(
                    stringResource(if (upload.inParts) R.string.send_stopped else R.string.failed_access),
                    color = MaterialTheme.colorScheme.error,
                    style = MaterialTheme.typography.bodySmall,
                )
            }
        }
        // As wide as their labels, so neither wraps to a taller button than the other.
        FlowRow(Modifier.padding(horizontal = 16.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Action(Icons.upload, stringResource(R.string.retry), Modifier.semantics { contentDescription = retry }) {
                model.retryUpload(upload.id)
            }
            Action(Icons.close, stringResource(R.string.remove), Modifier.semantics { contentDescription = remove }) {
                model.removeUpload(upload.id)
            }
        }
    }
}

@Composable
private fun Action(icon: ImageVector, text: String, modifier: Modifier, onClick: () -> Unit) =
    OutlinedButton(
        onClick,
        modifier.heightIn(min = 48.dp),
        shape = RoundedCornerShape(8.dp),
        border = BorderStroke(1.dp, MaterialTheme.colorScheme.outline),
    ) {
        Icon(icon, null, Modifier.padding(end = 8.dp))
        Text(text)
    }

/** The file's parts, grouped into at most 40 marks on one canvas. */
@Composable
private fun Marks(upload: Upload) {
    // Finished parts in the text's color; only the one in progress takes the accent.
    val done = MaterialTheme.colorScheme.onSurface
    val going = MaterialTheme.colorScheme.primary
    val todo = MaterialTheme.colorScheme.outlineVariant
    val label = stringResource(R.string.progress)
    Canvas(
        Modifier.fillMaxWidth().height(16.dp).semantics {
            contentDescription = label
            progressBarRangeInfo = ProgressBarRangeInfo(upload.percent / 100f, 0f..1f)
        },
    ) {
        val gap = 2.dp.toPx()
        val width = (size.width - gap * (upload.marks - 1)) / upload.marks
        // An empty file has nothing to fill: 1 as the divisor keeps it a number.
        val filled = upload.sent.toFloat() / upload.size.coerceAtLeast(1) * upload.marks
        for (i in 0 until upload.marks) {
            val at = Offset(i * (width + gap), 0f)
            drawRect(todo, at, Size(width, size.height))
            val part = (filled - i).coerceIn(0f, 1f)
            if (part > 0) drawRect(if (part < 1f) going else done, at.copy(y = size.height * (1 - part)), Size(width, size.height * part))
        }
    }
}
