package io.github.bielxdh3.telefs.ui

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.progressBarRangeInfo
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.AppState
import io.github.bielxdh3.telefs.R
import io.github.bielxdh3.telefs.Upload
import io.github.bielxdh3.telefs.UploadStatus
import io.github.bielxdh3.telefs.formatSize

@Composable
private fun status(upload: Upload, offline: Boolean) = stringResource(
    when {
        upload.status == UploadStatus.Done -> R.string.status_done
        upload.status == UploadStatus.Failed -> R.string.status_failed
        upload.status == UploadStatus.Paused -> R.string.status_paused
        offline -> R.string.status_waiting
        upload.status == UploadStatus.Uploading -> R.string.status_uploading
        else -> R.string.status_queued
    },
)

@Composable
fun UploadsScreen(model: AppModel, state: AppState) {
    val locale = LocalConfiguration.current.locales[0]
    val current = state.current
    val queued = state.uploads.filter { it.status != UploadStatus.Done && it.id != current?.id }
    val done = state.uploads.filter { it.status == UploadStatus.Done }

    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState())) {
        Title(stringResource(R.string.tab_uploads), Modifier.padding(16.dp))
        OfflineBanner(state.offline)
        if (state.uploads.isEmpty()) Note(stringResource(R.string.uploads_empty), Icons.upload)
        if (current != null) Current(model, state, current)
        if (queued.isNotEmpty()) Section(stringResource(R.string.up_next))
        for (upload in queued) {
            ListRow(upload.name, "${formatSize(upload.size, locale)} · ${status(upload, state.offline)}", null, { Thumbnail(upload.id, upload.name) }) {
                // Held or failed rows can be sent again from where they are.
                if (upload.status == UploadStatus.Paused || upload.status == UploadStatus.Failed) {
                    val label = if (upload.status == UploadStatus.Failed) R.string.retry else R.string.resume
                    IconButton({ model.togglePause(upload.id) }) {
                        Icon(Icons.play, "${stringResource(label)}: ${upload.name}")
                    }
                }
                IconButton({ model.askCancel(upload.id) }) {
                    Icon(Icons.close, stringResource(R.string.cancel_named, upload.name))
                }
            }
        }
        if (done.isNotEmpty()) Section(stringResource(R.string.completed))
        for (upload in done) {
            ListRow(upload.name, "${formatSize(upload.size, locale)} · ${status(upload, state.offline)}", null, { Thumbnail(upload.id, upload.name) })
        }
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

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun Current(model: AppModel, state: AppState, upload: Upload) {
    val locale = LocalConfiguration.current.locales[0]
    val folder = state.entries.find { it.id == upload.folder }?.name ?: stringResource(R.string.my_drive)
    val muted = MaterialTheme.colorScheme.onSurfaceVariant
    Column(Modifier.fillMaxWidth().padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Text(upload.name, style = MaterialTheme.typography.titleMedium)
        Text(stringResource(R.string.to_folder, folder), color = muted, style = MaterialTheme.typography.bodySmall)
        Text(stringResource(R.string.percent, upload.percent), style = MaterialTheme.typography.displaySmall)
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
            Text(status(upload, state.offline), Modifier.semantics { liveRegion = LiveRegionMode.Polite })
            val left = upload.secondsLeft()
            if (left != null && upload.status == UploadStatus.Uploading && !state.offline) {
                Text(
                    stringResource(R.string.speed_left, formatSize(upload.sent / upload.seconds, locale), left.toInt()),
                    color = muted,
                )
            }
        }
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            val failed = upload.status == UploadStatus.Failed
            val paused = upload.status == UploadStatus.Paused || failed
            Action(
                if (paused) Icons.play else Icons.pause,
                stringResource(
                    when {
                        failed -> R.string.retry
                        paused -> R.string.resume
                        else -> R.string.pause
                    },
                ),
                Modifier.weight(1f),
            ) {
                model.togglePause(upload.id)
            }
            Action(Icons.close, stringResource(R.string.cancel), Modifier.weight(1f)) { model.askCancel(upload.id) }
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
    val done = MaterialTheme.colorScheme.primary
    val todo = MaterialTheme.colorScheme.outlineVariant
    val label = stringResource(R.string.progress)
    Canvas(
        Modifier.fillMaxWidth().height(24.dp).semantics {
            contentDescription = label
            progressBarRangeInfo = ProgressBarRangeInfo(upload.percent / 100f, 0f..1f)
        },
    ) {
        val gap = 2.dp.toPx()
        val width = (size.width - gap * (upload.marks - 1)) / upload.marks
        val filled = upload.sent.toFloat() / upload.size * upload.marks
        for (i in 0 until upload.marks) {
            val at = Offset(i * (width + gap), 0f)
            drawRect(todo, at, Size(width, size.height))
            val part = (filled - i).coerceIn(0f, 1f)
            if (part > 0) drawRect(done, at.copy(y = size.height * (1 - part)), Size(width, size.height * part))
        }
    }
}
