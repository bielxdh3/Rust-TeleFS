package io.github.bielxdh3.telefs.ui

import android.content.ClipData
import android.content.ClipboardManager
import android.os.PersistableBundle
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.wrapContentHeight
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Checkbox
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TextField
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.DialogProperties
import androidx.compose.ui.window.SecureFlagPolicy
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.AppState
import io.github.bielxdh3.telefs.R
import io.github.bielxdh3.telefs.RecoveryModel
import io.github.bielxdh3.telefs.RecoveryNote

private fun message(note: RecoveryNote) = when (note) {
    RecoveryNote.WrongPassword -> R.string.password_wrong
    RecoveryNote.MissingKey -> R.string.recovery_missing
    RecoveryNote.WrongKey -> R.string.recovery_wrong
    RecoveryNote.MistypedKey -> R.string.recovery_mistyped
    RecoveryNote.NothingHere -> R.string.recovery_nothing_here
    RecoveryNote.NotSetUp -> R.string.recovery_not_set
    RecoveryNote.Damaged -> R.string.recovery_damaged
    RecoveryNote.OtherDevice -> R.string.recovery_other_device
    RecoveryNote.Uploading -> R.string.recovery_uploading
    RecoveryNote.Failed -> R.string.recovery_failed
}

@Composable
private fun NoteLine(note: RecoveryNote, modifier: Modifier = Modifier) = Text(
    stringResource(message(note)),
    modifier.semantics { liveRegion = LiveRegionMode.Polite },
    color = MaterialTheme.colorScheme.error,
    style = MaterialTheme.typography.bodySmall,
)

/** What asks for the drive's password before it is done. */
private enum class Step(val title: Int, val warning: Int? = null, val severe: Boolean = false) {
    KeyOn(R.string.recovery_key),
    KeyOff(R.string.recovery_key, R.string.recovery_remove_warning),
    NewKey(R.string.recovery_new_key, R.string.recovery_new_key_warning),
    PhoneOn(R.string.recovery_phone),
    PhoneOff(R.string.recovery_phone),
    BothOn(R.string.recovery_both, R.string.recovery_both_warning, severe = true),
    BothOff(R.string.recovery_both, R.string.recovery_new_key_warning),
}

/** For an encrypted drive: what can set a new password without the old one. */
@Composable
fun RecoverySettings(model: AppModel, state: AppState) {
    val recovery = model.recovery
    val drive = state.drive
    if (!recovery.supported || drive == null || !drive.encrypted || state.readOnly) return
    LaunchedEffect(drive.id) {
        recovery.forgetNote()
        recovery.read(drive.id)
    }
    val now = recovery.of(drive.id)
    val note = recovery.note(drive.id)
    if (now == null && note == null) return
    var pending by rememberSaveable { mutableStateOf<Step?>(null) }
    Section(stringResource(R.string.recovery_title))
    if (now != null) {
        // A key nobody confirmed does not count, nor does requiring it.
        val unseen = now.key && now.unseen
        val keyOn = now.key && !unseen
        val usable = !state.offline && !recovery.busy
        if (unseen) {
            Text(
                stringResource(R.string.recovery_unseen),
                Modifier.padding(horizontal = 16.dp),
                color = MaterialTheme.colorScheme.error,
                style = MaterialTheme.typography.bodySmall,
            )
        }
        // While both are required neither is turned off by itself.
        RecoverySwitch(R.string.recovery_key, keyOn, usable && !(keyOn && now.both)) {
            pending = when {
                !it -> Step.KeyOff
                now.key -> Step.NewKey
                else -> Step.KeyOn
            }
        }
        // While both are required a new key needs this phone's part of them.
        if (keyOn && (!now.both || now.thisPhone)) {
            Text(
                stringResource(R.string.recovery_new_key),
                Modifier.fillMaxWidth().clickable(usable, role = Role.Button) { pending = Step.NewKey }
                    .heightIn(min = 56.dp).wrapContentHeight().padding(horizontal = 16.dp),
            )
        }
        if (!(unseen && now.both)) {
            RecoverySwitch(R.string.recovery_phone, now.thisPhone, usable && !now.both) {
                pending = if (it) Step.PhoneOn else Step.PhoneOff
            }
        }
        // There is nothing to require both of until both are on. Without this phone's part, turning
        // the requirement off is the only way on.
        if (if (now.both) !unseen || !now.thisPhone else keyOn && now.thisPhone) {
            RecoverySwitch(R.string.recovery_both, now.both, usable) { pending = if (it) Step.BothOn else Step.BothOff }
        }
        if (recovery.busy) {
            LinearProgressIndicator(Modifier.fillMaxWidth().padding(horizontal = 16.dp))
            TextButton(recovery::cancel, Modifier.padding(horizontal = 4.dp)) { Text(stringResource(R.string.cancel)) }
        }
    }
    note?.let { NoteLine(it, Modifier.padding(horizontal = 16.dp)) }
    HorizontalDivider()
    pending?.let { change ->
        AskPassword(change, { pending = null }) { password ->
            when (change) {
                Step.KeyOn, Step.NewKey -> recovery.newKey(drive.id, password)
                Step.KeyOff -> recovery.removeKey(drive.id, password)
                Step.PhoneOn -> recovery.trustThisPhone(drive.id, password, true)
                Step.PhoneOff -> recovery.trustThisPhone(drive.id, password, false)
                Step.BothOn -> recovery.requireBoth(drive.id, password, true)
                Step.BothOff -> recovery.requireBoth(drive.id, password, false)
            }
        }
    }
}

@Composable
private fun RecoverySwitch(label: Int, on: Boolean, enabled: Boolean, change: (Boolean) -> Unit) {
    Row(
        Modifier.fillMaxWidth()
            .toggleable(on, enabled = enabled, role = Role.Switch, onValueChange = change)
            .heightIn(min = 56.dp).padding(horizontal = 16.dp, vertical = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Text(stringResource(label), Modifier.weight(1f))
        Switch(on, null, enabled = enabled)
    }
}

@Composable
private fun AskPassword(change: Step, close: () -> Unit, done: (String) -> Unit) {
    // Not saveable: a password is never written to the saved state.
    var password by remember { mutableStateOf("") }
    AlertDialog(
        onDismissRequest = close,
        shape = RoundedCornerShape(16.dp),
        title = { Text(stringResource(change.title)) },
        text = {
            Column(Modifier.verticalScroll(rememberScrollState()), Arrangement.spacedBy(8.dp)) {
                change.warning?.let {
                    Text(
                        stringResource(it),
                        color = if (change.severe) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurface,
                    )
                }
                SecretField(password, R.string.drive_password_label) { password = it }
            }
        },
        confirmButton = {
            TextButton(
                {
                    close()
                    done(password)
                },
                enabled = password.isNotEmpty(),
            ) { Text(stringResource(R.string.recovery_confirm)) }
        },
        dismissButton = { TextButton(close) { Text(stringResource(R.string.cancel)) } },
    )
}

/**
 * A new key, shown this once. Only saying that it was written down closes it, and its window is secure:
 * no screenshot and no picture among the recent apps.
 */
@Composable
fun RecoveryKeyDialog(recovery: RecoveryModel) {
    if (recovery.onlyHere) {
        AlertDialog(
            onDismissRequest = recovery::onlyHereSeen,
            shape = RoundedCornerShape(16.dp),
            text = { Text(stringResource(R.string.recovery_only_here)) },
            confirmButton = { TextButton(recovery::onlyHereSeen) { Text(stringResource(R.string.recovery_done)) } },
        )
    }
    val key = recovery.key ?: return
    val context = LocalContext.current
    var written by remember(key) { mutableStateOf(false) }
    AlertDialog(
        onDismissRequest = {},
        properties = DialogProperties(
            dismissOnBackPress = false,
            dismissOnClickOutside = false,
            securePolicy = SecureFlagPolicy.SecureOn,
        ),
        shape = RoundedCornerShape(16.dp),
        title = { Text(stringResource(R.string.recovery_key_title)) },
        text = {
            // The buttons scroll with the key: large text on a small screen still reaches them.
            Column(Modifier.verticalScroll(rememberScrollState()), Arrangement.spacedBy(8.dp)) {
                Text(key, style = MaterialTheme.typography.titleMedium, fontFamily = FontFamily.Monospace)
                OutlineButton(stringResource(R.string.recovery_copy), {
                    val clip = ClipData.newPlainText("TeleFS", key)
                    // Keeps it out of the keyboard's and the system's previews.
                    clip.description.extras = PersistableBundle().apply {
                        putBoolean("android.content.extra.IS_SENSITIVE", true)
                    }
                    context.getSystemService(ClipboardManager::class.java).setPrimaryClip(clip)
                })
                Row(
                    Modifier.fillMaxWidth()
                        .toggleable(written, role = Role.Checkbox) { written = it }
                        .heightIn(min = 48.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                    Checkbox(written, null)
                    Text(stringResource(R.string.recovery_written), Modifier.weight(1f))
                }
                MainButton(stringResource(R.string.recovery_done), recovery::written, written)
            }
        },
        confirmButton = {},
    )
}

/** Where the drive's password is asked; offered only once recovery was set up. */
@Composable
fun ForgotPassword(model: AppModel, state: AppState) {
    val recovery = model.recovery
    val drive = state.drive
    if (!recovery.supported || drive == null) return
    LaunchedEffect(drive.id) { recovery.read(drive.id) }
    val now = recovery.of(drive.id) ?: return
    if (!now.key && !now.thisPhone) return
    var open by rememberSaveable { mutableStateOf(false) }
    LinkButton(stringResource(R.string.recovery_forgot), {
        recovery.forgetNote()
        open = true
    })
    if (!open) return
    // Not saveable: neither the key nor a password is written to the saved state.
    var key by remember { mutableStateOf("") }
    var new by remember { mutableStateOf("") }
    var again by remember { mutableStateOf("") }
    val close = { open = false }
    AlertDialog(
        onDismissRequest = close,
        shape = RoundedCornerShape(16.dp),
        title = { Text(stringResource(R.string.recovery_recover_title)) },
        text = {
            Column(Modifier.verticalScroll(rememberScrollState()), Arrangement.spacedBy(8.dp)) {
                if (now.key) {
                    val optional = now.thisPhone && !now.both
                    TextField(
                        key,
                        {
                            key = it
                            recovery.forgetNote()
                        },
                        Modifier.width(232.dp),
                        label = {
                            Text(stringResource(if (optional) R.string.recovery_key_optional else R.string.recovery_key))
                        },
                        // Seen while typed, but not learnt by the keyboard.
                        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password, autoCorrectEnabled = false),
                    )
                }
                SecretField(new, R.string.password_new) { new = it }
                SecretField(again, R.string.password_again) { again = it }
                recovery.note(drive.id)?.let { NoteLine(it) }
                if (recovery.busy) LinearProgressIndicator(Modifier.fillMaxWidth())
                MainButton(
                    stringResource(R.string.recovery_recover),
                    {
                        recovery.recover(drive.id, key, new) {
                            open = false
                            model.openRecovered(drive.id, new)
                        }
                    },
                    // Counted by character, as the engine does.
                    new.codePointCount(0, new.length) >= 6 && new == again && !recovery.busy && !state.offline,
                )
                OutlineButton(stringResource(R.string.cancel), { if (recovery.busy) recovery.cancel() else close() })
            }
        },
        confirmButton = {},
    )
}
