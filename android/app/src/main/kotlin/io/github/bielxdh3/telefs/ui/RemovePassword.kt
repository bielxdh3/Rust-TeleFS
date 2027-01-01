package io.github.bielxdh3.telefs.ui

import androidx.activity.compose.LocalActivity
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.wrapContentHeight
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.AppState
import io.github.bielxdh3.telefs.R
import io.github.bielxdh3.telefs.RemovalNote

private fun message(note: RemovalNote) = when (note) {
    RemovalNote.Done -> R.string.remove_password_done
    RemovalNote.Wrong -> R.string.remove_password_wrong
    RemovalNote.OnPc -> R.string.remove_password_on_pc
    RemovalNote.NoPassword -> R.string.remove_password_none
    RemovalNote.Gone -> R.string.remove_password_gone
    RemovalNote.Newer -> R.string.drive_newer
    RemovalNote.Unconfirmed -> R.string.remove_password_unconfirmed
}

/** Under "Change drive password"; what came of it stays after the action itself is gone. */
@Composable
fun RemovePasswordSettings(model: AppModel, state: AppState) {
    val removal = model.removal
    val drive = state.drive ?: return
    val offered = !state.demo && !state.readOnly && drive.encrypted
    val note = removal.note(drive.id)
    if (!offered && note == null) return
    var asking by rememberSaveable { mutableStateOf(false) }
    if (offered) {
        val usable = !removal.busy && !state.offline
        Text(
            stringResource(R.string.remove_password),
            Modifier.fillMaxWidth().clickable(usable, role = Role.Button) { asking = true }
                .heightIn(min = 56.dp).wrapContentHeight().padding(horizontal = 16.dp),
            color = if (usable) MaterialTheme.colorScheme.onSurface else MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
    if (removal.busy) {
        val running = stringResource(R.string.remove_password_running)
        LinearProgressIndicator(
            Modifier.fillMaxWidth().padding(horizontal = 16.dp).semantics {
                contentDescription = running
                liveRegion = LiveRegionMode.Polite
            },
        )
    }
    note?.let {
        val activity = LocalActivity.current
        DisposableEffect(drive.id, it) {
            // Turning the phone is not leaving the screen.
            onDispose { if (activity?.isChangingConfigurations != true) removal.seen(drive.id, it) }
        }
        Text(
            stringResource(message(it)),
            Modifier.padding(horizontal = 16.dp).semantics { liveRegion = LiveRegionMode.Polite },
            color = if (it == RemovalNote.Done) MaterialTheme.colorScheme.onSurfaceVariant else MaterialTheme.colorScheme.error,
            style = MaterialTheme.typography.bodySmall,
        )
    }
    HorizontalDivider()
    if (asking && offered) ConfirmRemoval({ asking = false }) { removal.remove(drive.id, it) }
}

/** The one confirmation. Keeping is the filled button; removing waits for the current password. */
@Composable
private fun ConfirmRemoval(close: () -> Unit, remove: (String) -> Unit) {
    // Not saveable: a password is never written to the saved state.
    var password by remember { mutableStateOf("") }
    val error = MaterialTheme.colorScheme.error
    AlertDialog(
        onDismissRequest = close,
        shape = RoundedCornerShape(16.dp),
        title = { Text(stringResource(R.string.remove_password_title)) },
        text = {
            // The buttons scroll with the text: large text on a small screen still reaches them.
            Column(Modifier.verticalScroll(rememberScrollState()), Arrangement.spacedBy(8.dp)) {
                Text(stringResource(R.string.remove_password_warning))
                Text(stringResource(R.string.remove_password_final))
                SecretField(password, R.string.password_current) { password = it }
                MainButton(stringResource(R.string.remove_password_keep), close)
                OutlinedButton(
                    {
                        close()
                        remove(password)
                    },
                    Modifier.fillMaxWidth().heightIn(min = 48.dp),
                    enabled = password.isNotEmpty(),
                    shape = RoundedCornerShape(8.dp),
                    border = BorderStroke(1.dp, if (password.isNotEmpty()) error else MaterialTheme.colorScheme.outline),
                    colors = ButtonDefaults.outlinedButtonColors(contentColor = error),
                ) { Text(stringResource(R.string.remove_password)) }
            }
        },
        confirmButton = {},
    )
}
