package io.github.bielxdh3.telefs.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.wrapContentHeight
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextField
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.AppState
import io.github.bielxdh3.telefs.Drive
import io.github.bielxdh3.telefs.R
import io.github.bielxdh3.telefs.RemoveNote
import kotlinx.coroutines.delay

/** How long the delete button stays shut after the question appears. */
private const val WAIT_SECONDS = 3

/** The two ways to be rid of the open drive, in Settings. */
@Composable
fun DriveRemoval(model: AppModel, state: AppState, drive: Drive) {
    var removing by rememberSaveable { mutableStateOf(false) }
    var deleting by rememberSaveable { mutableStateOf(false) }
    if (removing) RemoveDialog(model, drive.name) { removing = false }
    if (deleting) DeleteDialog(model, drive.name) { deleting = false }
    Action(R.string.drive_remove, !state.removing) { removing = true }
    Action(R.string.drive_delete, !state.removing, error = true) { deleting = true }
    val note = when {
        state.removing -> R.string.drive_removing
        else -> when (state.removeNote) {
            RemoveNote.Unsent -> R.string.drive_remove_unsent
            RemoveNote.Unreachable -> R.string.drive_remove_offline
            RemoveNote.Busy -> R.string.drive_remove_busy
            RemoveNote.InUse -> R.string.drive_delete_in_use
            RemoveNote.Wait -> R.string.drive_delete_telegram_wait
            RemoveNote.Newer -> R.string.drive_delete_newer
            RemoveNote.Failed -> R.string.drive_remove_failed
            null -> null
        }
    }
    note?.let {
        Text(
            stringResource(it),
            Modifier.padding(horizontal = 16.dp).semantics { liveRegion = LiveRegionMode.Polite },
            color = if (state.removing) MaterialTheme.colorScheme.onSurfaceVariant else MaterialTheme.colorScheme.error,
            style = MaterialTheme.typography.bodySmall,
        )
    }
    HorizontalDivider()
}

@Composable
private fun Action(label: Int, enabled: Boolean, error: Boolean = false, onClick: () -> Unit) {
    Text(
        stringResource(label),
        Modifier.fillMaxWidth().clickable(enabled, role = Role.Button, onClick = onClick)
            .heightIn(min = 56.dp).wrapContentHeight().padding(horizontal = 16.dp),
        color = if (error) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurface,
    )
}

@Composable
private fun RemoveDialog(model: AppModel, name: String, onClose: () -> Unit) {
    val half by produceState(false) { value = model.holdsRecoveryHalf() }
    AlertDialog(
        onDismissRequest = onClose,
        shape = RoundedCornerShape(16.dp),
        title = { Text(stringResource(R.string.drive_remove_title)) },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(stringResource(R.string.drive_remove_text, name))
                if (half) Text(stringResource(R.string.recovery_remove_half), color = MaterialTheme.colorScheme.error)
            }
        },
        confirmButton = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                MainButton(stringResource(R.string.drive_remove_confirm), {
                    model.removeDrive()
                    onClose()
                })
                OutlineButton(stringResource(R.string.cancel), onClose)
            }
        },
    )
}

/** Shut until the drive's name is typed and [WAIT_SECONDS] have passed. */
@Composable
private fun DeleteDialog(model: AppModel, name: String, onClose: () -> Unit) {
    var typed by rememberSaveable { mutableStateOf("") }
    // Not saved: turning the phone starts the wait again.
    var left by remember { mutableIntStateOf(WAIT_SECONDS) }
    LaunchedEffect(Unit) {
        while (left > 0) {
            delay(1_000)
            left--
        }
    }
    // Until the answer is here, it is taken to be on other devices.
    val shared by produceState(true) { value = model.driveShared() }
    AlertDialog(
        onDismissRequest = onClose,
        shape = RoundedCornerShape(16.dp),
        title = { Text(stringResource(R.string.drive_delete_title, name)) },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(stringResource(if (shared) R.string.drive_delete_shared else R.string.drive_delete_text))
                TextField(
                    typed,
                    { typed = it },
                    // A fixed width, as in NameDialog.
                    Modifier.width(232.dp),
                    label = { Text(stringResource(R.string.drive_delete_name)) },
                    singleLine = true,
                )
            }
        },
        confirmButton = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                MainButton(
                    if (left > 0) {
                        stringResource(R.string.drive_delete_wait, left)
                    } else {
                        stringResource(R.string.drive_delete_confirm)
                    },
                    {
                        model.deleteDrive()
                        onClose()
                    },
                    left == 0 && typed == name,
                )
                OutlineButton(stringResource(R.string.cancel), onClose)
            }
        },
    )
}
