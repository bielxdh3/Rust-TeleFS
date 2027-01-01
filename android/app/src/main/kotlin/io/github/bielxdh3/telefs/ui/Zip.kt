package io.github.bielxdh3.telefs.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.IconButton
import androidx.compose.material3.Icon
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.AppState
import io.github.bielxdh3.telefs.R
import io.github.bielxdh3.telefs.formatSize

@Composable
fun ZipButton(onClick: () -> Unit) {
    IconButton(onClick) { Icon(Icons.zip, stringResource(R.string.zip)) }
}

/** Where the ZIP of [ids] goes. */
@Composable
fun ZipDialog(model: AppModel, state: AppState, ids: Set<Int>, onClose: () -> Unit) {
    AlertDialog(
        onDismissRequest = onClose,
        shape = RoundedCornerShape(16.dp),
        title = { Text(stringResource(R.string.zip)) },
        confirmButton = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                // One at a time in the drive.
                if (!state.readOnly) {
                    MainButton(
                        stringResource(R.string.zip_make),
                        {
                            onClose()
                            model.makeZip(ids)
                        },
                        enabled = state.zip == null,
                    )
                }
                OutlineButton(stringResource(R.string.zip_download), {
                    onClose()
                    model.askZipDownload(ids)
                })
                OutlineButton(stringResource(R.string.cancel), onClose)
            }
        },
    )
}

/** The ZIP being made, or why one was not. */
@Composable
fun ZipBar(model: AppModel, state: AppState) {
    val work = state.zip
    val note = state.zipNote
    if (work == null && note == null) return
    HorizontalDivider()
    Column(Modifier.fillMaxWidth().padding(horizontal = 16.dp)) {
        if (work != null) {
            val percent = if (work.total == 0L) 0 else (work.done * 100 / work.total).toInt()
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(
                    if (work.name.isEmpty()) {
                        stringResource(R.string.zip_preparing)
                    } else {
                        stringResource(R.string.zip_making, work.name, percent)
                    },
                    Modifier.weight(1f),
                )
                LinkButton(stringResource(R.string.cancel), model::cancelZip)
            }
            LinearProgressIndicator({ percent / 100f }, Modifier.fillMaxWidth())
        }
        if (note != null) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                val locale = LocalConfiguration.current.locales[0]
                Text(
                    when {
                        note.missing > 0 -> stringResource(R.string.zip_no_room, formatSize(note.missing, locale))
                        note.path.isNullOrEmpty() -> stringResource(R.string.zip_failed)
                        else -> stringResource(R.string.zip_failed_file, note.path)
                    },
                    Modifier.weight(1f).semantics { liveRegion = LiveRegionMode.Polite },
                    color = MaterialTheme.colorScheme.error,
                )
                LinkButton(stringResource(R.string.zip_close), model::dismissZipNote)
            }
        }
    }
}

/** How a folder of the phone is sent: file by file unless the person says otherwise. */
@Composable
fun SendFolderDialog(onFiles: () -> Unit, onZip: () -> Unit, onClose: () -> Unit, busy: Boolean = false) {
    AlertDialog(
        onDismissRequest = onClose,
        shape = RoundedCornerShape(16.dp),
        title = { Text(stringResource(R.string.send_folder)) },
        confirmButton = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                MainButton(stringResource(R.string.zip_files), onFiles)
                // One ZIP at a time is made in the drive.
                if (!busy) OutlineButton(stringResource(R.string.zip_one), onZip)
                OutlineButton(stringResource(R.string.cancel), onClose)
            }
        },
    )
}
