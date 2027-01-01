package io.github.bielxdh3.telefs.ui

import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.collapse
import androidx.compose.ui.semantics.expand
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.material3.TextButton
import androidx.compose.material3.OutlinedButton
import androidx.activity.result.contract.ActivityResultContracts
import androidx.activity.compose.rememberLauncherForActivityResult
import android.provider.DocumentsContract
import android.content.Intent
import android.content.Context
import android.content.SharedPreferences
import android.content.pm.ApplicationInfo
import android.os.Build
import androidx.activity.compose.LocalActivity
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.wrapContentHeight
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import androidx.compose.ui.platform.LocalContext
import io.github.bielxdh3.telefs.AppLock
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.BackgroundBackup
import io.github.bielxdh3.telefs.AppState
import io.github.bielxdh3.telefs.BackupFolder
import io.github.bielxdh3.telefs.MainActivity
import io.github.bielxdh3.telefs.PasswordNote
import io.github.bielxdh3.telefs.R
import io.github.bielxdh3.telefs.openArchive
import io.github.bielxdh3.telefs.TeleFsDocumentsProvider
import io.github.bielxdh3.telefs.Thumbnails
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.OutlinedTextField
import androidx.compose.ui.text.input.KeyboardType
import io.github.bielxdh3.telefs.DEFAULT_CACHE_GB
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.runtime.DisposableEffect
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.text.input.ImeAction

@Composable
fun SettingsScreen(model: AppModel, state: AppState, theme: String, onTheme: (String) -> Unit, lock: AppLock, ask: Ask) {
    val activity = LocalActivity.current!!
    val prefs = remember { activity.getSharedPreferences(MainActivity.PREFS, Context.MODE_PRIVATE) }
    val language = prefs.getString(MainActivity.LANGUAGE, "").orEmpty()

    if (state.askingSignOut) SignOutDialog(model, state.lostBySigningOut)

    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState())) {
        Title(stringResource(R.string.tab_settings), Modifier.padding(16.dp))
        state.account?.let {
            Column(
                Modifier.fillMaxWidth().heightIn(min = 56.dp).padding(horizontal = 16.dp, vertical = 8.dp),
            ) {
                Text(it.name, style = MaterialTheme.typography.titleMedium)
                Text(it.phone, color = MaterialTheme.colorScheme.onSurfaceVariant, style = MaterialTheme.typography.bodySmall)
            }
            HorizontalDivider()
        }
        state.drive?.let {
            Column(
                Modifier.fillMaxWidth().clickable(role = Role.Button, onClick = model::switchDrive)
                    .heightIn(min = 56.dp).padding(horizontal = 16.dp, vertical = 8.dp),
            ) {
                Text(stringResource(R.string.switch_drive))
                Text(it.name, color = MaterialTheme.colorScheme.onSurfaceVariant, style = MaterialTheme.typography.bodySmall)
            }
            HorizontalDivider()
        }
        if (state.drive != null && !state.readOnly) {
            var renaming by rememberSaveable { mutableStateOf(false) }
            if (renaming) {
                NameDialog(
                    stringResource(R.string.rename_drive),
                    state.drive.name,
                    stringResource(R.string.save),
                    model::renameDrive,
                ) { renaming = false }
            }
            Text(
                stringResource(R.string.rename_drive),
                Modifier.fillMaxWidth().clickable(role = Role.Button) { renaming = true }
                    .heightIn(min = 56.dp).wrapContentHeight().padding(horizontal = 16.dp),
            )
            if (state.renameFailed) {
                Text(
                    stringResource(R.string.rename_drive_failed),
                    Modifier.padding(horizontal = 16.dp).semantics { liveRegion = LiveRegionMode.Polite },
                    color = MaterialTheme.colorScheme.error,
                    style = MaterialTheme.typography.bodySmall,
                )
            }
            HorizontalDivider()
        }
        if (!state.demo && state.drive != null && !state.readOnly && !state.drive.passwordRemoved) {
            var choosing by rememberSaveable { mutableStateOf(false) }
            val encrypted = state.drive.encrypted
            val label = stringResource(if (encrypted) R.string.password_change else R.string.password_add)
            if (choosing) {
                PasswordDialog(
                    label,
                    stringResource(if (encrypted) R.string.password_lost else R.string.password_add_warning),
                    encrypted,
                    { old, new, hint -> if (encrypted) model.changeDrivePassword(old, new, hint) else model.encryptDrive(new, hint) },
                ) { choosing = false }
            }
            Text(
                label,
                Modifier.fillMaxWidth().clickable(!model.removal.busy, role = Role.Button) { choosing = true }
                    .heightIn(min = 56.dp).wrapContentHeight().padding(horizontal = 16.dp),
            )
            state.passwordNote?.let {
                val note = when (it) {
                    PasswordNote.Done -> R.string.password_done
                    PasswordNote.Wrong -> R.string.password_wrong
                    PasswordNote.OnPc -> R.string.password_on_pc
                    PasswordNote.Newer -> R.string.drive_newer
                    PasswordNote.Failed -> R.string.password_failed
                }
                Text(
                    stringResource(note),
                    Modifier.padding(horizontal = 16.dp).semantics { liveRegion = LiveRegionMode.Polite },
                    color = if (it == PasswordNote.Done) MaterialTheme.colorScheme.onSurfaceVariant else MaterialTheme.colorScheme.error,
                    style = MaterialTheme.typography.bodySmall,
                )
            }
            HorizontalDivider()
        }
        RemovePasswordSettings(model, state)
        RecoverySettings(model, state)
        if (!state.demo && state.drive != null && !state.readOnly) {
            Text(
                stringResource(R.string.trash_title),
                Modifier.fillMaxWidth().clickable(role = Role.Button, onClick = model::openTrash)
                    .heightIn(min = 56.dp).wrapContentHeight().padding(horizontal = 16.dp),
            )
            HorizontalDivider()
        }
        if (state.drive != null) {
            Text(
                stringResource(R.string.archive_title),
                Modifier.fillMaxWidth().clickable(role = Role.Button) { model.openArchive() }
                    .heightIn(min = 56.dp).wrapContentHeight().padding(horizontal = 16.dp),
            )
            HorizontalDivider()
        }
        if (!state.demo && state.drive != null) {
            PrefRow(prefs, MainActivity.TRASH_FOLDER, true, R.string.trash_folder) { model.refreshDrive() }
        }
        EarlierVersionsRow(model, state)
        VersionSettings(model, state)
        state.drive?.let { DriveRemoval(model, state, it) }
        Section(stringResource(R.string.theme))
        Choices(
            listOf("" to R.string.follow_phone, "light" to R.string.theme_light, "dark" to R.string.theme_dark),
            theme,
            onTheme,
        )
        AccentChoice()
        Section(stringResource(R.string.language))
        // Each language is named in itself.
        Choices(
            listOf("" to R.string.follow_phone, "pt-BR" to R.string.language_pt, "en" to R.string.language_en),
            language,
        ) {
            if (it != language) {
                prefs.edit().putString(MainActivity.LANGUAGE, it).commit()
                activity.recreate()
            }
        }
        Section(stringResource(R.string.tab_uploads))
        // A queue held for Wi-Fi may be asleep: it looks again now.
        PrefRow(prefs, MainActivity.MOBILE_DATA, false, R.string.mobile_data) { model.foregrounded() }
        PrefRow(prefs, MainActivity.HIDE_NAME, true, R.string.hide_name)
        if (!state.demo) {
            PrefRow(prefs, MainActivity.VERIFY_UPLOADS, true, R.string.verify_uploads) {
                model.setVerifyUploads(prefs.getBoolean(MainActivity.VERIFY_UPLOADS, true))
            }
            Advanced {
                ReadCache(prefs, model)
                PrefRow(prefs, MainActivity.COMPRESS_OFFLINE, false, R.string.compress_offline)
            }
        }
        if (!state.demo) SpeedLimits(prefs) { model.applySpeedLimits(prefs) }
        if (!state.demo) ProxyRow(model)
        // Nothing can be sent to a drive that only reads.
        if (!state.demo && !state.readOnly) {
            val unnamed = stringResource(R.string.phone_folder)
            val picker = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocumentTree()) { tree ->
                if (tree == null) return@rememberLauncherForActivityResult
                // Kept past a restart, or the folder could not be read then.
                activity.contentResolver.takePersistableUriPermission(
                    tree,
                    Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION,
                )
                val name = DocumentsContract.getTreeDocumentId(tree).substringAfterLast(':').substringAfterLast('/')
                model.addBackupFolder(tree.toString(), name.ifBlank { unnamed })
            }
            var background by remember { mutableStateOf(BackgroundBackup.isOn(activity)) }
            BackupSection(
                state.backupFolders,
                { picker.launch(null) },
                model::removeBackupFolder,
                model::moveBackupFolder,
                state.backupUnreadable,
                background,
            ) {
                BackgroundBackup.set(activity, it)
                background = it
            }
        }
        if (!state.demo) {
            var thumbnails by remember { mutableStateOf(prefs.getString(MainActivity.THUMBNAILS, null) ?: Thumbnails.ON) }
            Section(stringResource(R.string.thumbnails))
            Choices(
                listOf(
                    Thumbnails.ON to R.string.thumbnails_on,
                    Thumbnails.WIFI to R.string.thumbnails_wifi,
                    Thumbnails.OFF to R.string.thumbnails_off,
                ),
                thumbnails,
            ) {
                thumbnails = it
                prefs.edit().putString(MainActivity.THUMBNAILS, it).apply()
            }
        }
        Section(stringResource(R.string.security))
        AppLockRow(lock, ask)
        LockDelayChoice(lock)
        // With the lock on the drives stay in the system's picker unless hidden here.
        if (!state.demo && lock.enabled) {
            PrefRow(prefs, MainActivity.HIDE_DRIVE, false, R.string.hide_drive) {
                TeleFsDocumentsProvider.changed(activity)
            }
        }
        if (!state.demo) {
            Row(
                Modifier.fillMaxWidth()
                    .toggleable(state.askPassword, role = Role.Switch, onValueChange = model::setAskPassword)
                    .heightIn(min = 56.dp).padding(horizontal = 16.dp, vertical = 8.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Text(stringResource(R.string.ask_drive_password), Modifier.weight(1f))
                Switch(state.askPassword, null)
            }
        }
        Row(
            Modifier.fillMaxWidth()
                .toggleable(state.resumeOnAdd, role = Role.Switch, onValueChange = model::setResumeOnAdd)
                .heightIn(min = 56.dp).padding(horizontal = 16.dp, vertical = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Text(stringResource(R.string.resume_on_add), Modifier.weight(1f))
            Switch(state.resumeOnAdd, null)
        }
        // Testers' switches: not in a release, nor in the minified build made like one.
        if (activity.applicationInfo.flags and ApplicationInfo.FLAG_DEBUGGABLE != 0) {
            Section(stringResource(R.string.demo))
            Row(
                Modifier.fillMaxWidth()
                    .toggleable(state.offline, role = Role.Switch, onValueChange = model::setOffline)
                    .heightIn(min = 56.dp).padding(horizontal = 16.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(stringResource(R.string.demo_offline), Modifier.weight(1f))
                Switch(state.offline, null)
            }
            Row(
                Modifier.fillMaxWidth()
                    .toggleable(state.catalogError, role = Role.Switch, onValueChange = model::setCatalogError)
                    .heightIn(min = 56.dp).padding(horizontal = 16.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(stringResource(R.string.demo_catalog_error), Modifier.weight(1f))
                Switch(state.catalogError, null)
            }
            Text(
                stringResource(R.string.demo_lose_access),
                Modifier.fillMaxWidth().clickable(role = Role.Button, onClick = model::loseAccess)
                    .heightIn(min = 56.dp).wrapContentHeight().padding(horizontal = 16.dp),
            )
        }
        HorizontalDivider(Modifier.padding(top = 8.dp))
        // A full-width row, so it starts where the other rows do.
        Text(
            stringResource(R.string.sign_out),
            Modifier.fillMaxWidth().clickable(role = Role.Button, onClick = model::askSignOut)
                .heightIn(min = 56.dp).wrapContentHeight().padding(horizontal = 16.dp),
            color = MaterialTheme.colorScheme.primary,
            style = MaterialTheme.typography.labelLarge,
        )
        Text(
            stringResource(R.string.version_line),
            Modifier.padding(start = 16.dp, top = 16.dp, end = 16.dp),
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            style = MaterialTheme.typography.bodySmall,
        )
        val version = remember { activity.packageManager.getPackageInfo(activity.packageName, 0).versionName.orEmpty() }
        val build = stringResource(R.string.build_code)
        Text(
            if (build.isEmpty()) version else "$version-r $build",
            Modifier.padding(start = 16.dp, end = 16.dp, bottom = 16.dp),
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            style = MaterialTheme.typography.bodySmall,
        )
    }
}

@Composable
private fun SignOutDialog(model: AppModel, lost: Int) {
    var text = stringResource(R.string.sign_out_text)
    if (lost > 0) text = pluralStringResource(R.plurals.sign_out_lost, lost, lost) + " " + text
    AlertDialog(
        onDismissRequest = model::staySignedIn,
        shape = RoundedCornerShape(16.dp),
        title = { Text(stringResource(R.string.sign_out_title)) },
        text = { Text(text) },
        confirmButton = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                MainButton(stringResource(R.string.sign_out_keep), model::staySignedIn)
                OutlineButton(stringResource(R.string.sign_out), model::signOut, MaterialTheme.colorScheme.error)
            }
        },
    )
}

@Composable
internal fun PrefRow(prefs: SharedPreferences, key: String, default: Boolean, label: Int, changed: () -> Unit = {}) {
    var on by remember { mutableStateOf(prefs.getBoolean(key, default)) }
    Row(
        Modifier.fillMaxWidth()
            .toggleable(on, role = Role.Switch) {
                on = it
                prefs.edit().putBoolean(key, it).apply()
                changed()
            }
            .heightIn(min = 56.dp).padding(horizontal = 16.dp, vertical = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Text(stringResource(label), Modifier.weight(1f))
        Switch(on, null)
    }
}

/** The size is typed, and applies when editing ends; an empty field changes nothing. */
@Composable
private fun ReadCache(prefs: SharedPreferences, model: AppModel) {
    var size by rememberSaveable { mutableStateOf(prefs.getInt(MainActivity.CACHE_GB, DEFAULT_CACHE_GB).toString()) }
    var focused by remember { mutableStateOf(false) }
    val focus = LocalFocusManager.current
    val activity = LocalActivity.current
    fun commit() {
        // Turning the phone is not the end of typing.
        if (activity?.isChangingConfigurations == true) return
        val typed = size.toIntOrNull() ?: return
        if (typed == prefs.getInt(MainActivity.CACHE_GB, DEFAULT_CACHE_GB)) return
        prefs.edit().putInt(MainActivity.CACHE_GB, typed).apply()
        model.setReadCacheSize(typed)
    }
    // Leaving the screen ends the editing too.
    DisposableEffect(Unit) { onDispose { commit() } }
    OutlinedTextField(
        size,
        { typed -> size = typed.filter { it in '0'..'9' }.take(4) },
        Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp)
            .onFocusChanged {
                if (focused && !it.isFocused) commit()
                focused = it.isFocused
            },
        label = { Text(stringResource(R.string.read_cache)) },
        suffix = { Text("GB") },
        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number, imeAction = ImeAction.Done),
        keyboardActions = KeyboardActions(onDone = {
            commit()
            focus.clearFocus()
        }),
        singleLine = true,
    )
    Text(
        stringResource(R.string.clear_cache),
        Modifier.fillMaxWidth().clickable(role = Role.Button, onClick = model::clearReadCache)
            .heightIn(min = 56.dp).wrapContentHeight().padding(horizontal = 16.dp),
    )
}

/** Technical settings, closed until asked for. */
@Composable
internal fun Advanced(content: @Composable () -> Unit) {
    var open by rememberSaveable { mutableStateOf(false) }
    Row(
        Modifier.fillMaxWidth().clickable(role = Role.Button) { open = !open }
            .semantics {
                val toggle = {
                    open = !open
                    true
                }
                if (open) collapse(action = toggle) else expand(action = toggle)
            }
            .heightIn(min = 56.dp).padding(horizontal = 16.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(stringResource(R.string.advanced), Modifier.weight(1f))
        // For the eyes only: a screen reader is told by expand and collapse.
        Text(if (open) "\u25BE" else "\u25B8", Modifier.clearAndSetSemantics {})
    }
    if (open) content()
}

private val LOCK_DELAYS = listOf(
    "30" to R.string.delay_30_seconds,
    "60" to R.string.delay_1_minute,
    "300" to R.string.delay_5_minutes,
    "900" to R.string.delay_15_minutes,
    "1800" to R.string.delay_30_minutes,
)

/** How long away before the lock asks again; nothing to choose while it is off. */
@Composable
fun LockDelayChoice(lock: AppLock) {
    if (!lock.enabled) return
    Section(stringResource(R.string.lock_after))
    Choices(LOCK_DELAYS, (lock.delay / 1000).toString()) { lock.chooseDelay(it.toLong() * 1000) }
}

@Composable
fun AccentChoice() {
    val accent = LocalAccent.current
    val context = LocalContext.current
    Section(stringResource(R.string.accent))
    Choices(ACCENTS, accent.value) {
        accent.value = it
        context.getSharedPreferences(MainActivity.PREFS, Context.MODE_PRIVATE).edit().putString("accent", it).apply()
    }
}

/** Off until a folder is chosen. */
@Composable
fun BackupSection(
    folders: List<BackupFolder>,
    onChoose: () -> Unit,
    onStop: (String) -> Unit,
    onMove: (String, Boolean) -> Unit = { _, _ -> },
    unreadable: Set<String> = emptySet(),
    background: Boolean = false,
    onBackground: (Boolean) -> Unit = {},
) {
    var leaving by rememberSaveable { mutableStateOf<String?>(null) }
    var moving by rememberSaveable { mutableStateOf<String?>(null) }
    var warning by rememberSaveable { mutableStateOf(false) }
    Section(stringResource(R.string.backup_title))
    Column(Modifier.padding(horizontal = 16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        if (folders.isEmpty()) {
            Text(
                stringResource(R.string.backup_off),
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                style = MaterialTheme.typography.bodySmall,
            )
        }
        for (folder in folders) {
            Row(Modifier.fillMaxWidth().heightIn(min = 56.dp), verticalAlignment = Alignment.CenterVertically) {
                Column(Modifier.weight(1f)) {
                    Text(folder.name)
                    val gone = folder.tree in unreadable
                    Text(
                        if (gone) stringResource(R.string.backup_unreadable) else stringResource(R.string.backup_to, folder.name),
                        color = if (gone) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant,
                        style = MaterialTheme.typography.bodySmall,
                    )
                }
                TextButton(onClick = { leaving = folder.tree }) { Text(stringResource(R.string.backup_remove)) }
            }
            Row(
                Modifier.fillMaxWidth()
                    .toggleable(folder.move, role = Role.Switch) { if (it) moving = folder.tree else onMove(folder.tree, false) }
                    .heightIn(min = 48.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Text(stringResource(R.string.backup_move), Modifier.weight(1f))
                Switch(folder.move, null)
            }
        }
        OutlinedButton(onClick = onChoose) { Text(stringResource(R.string.backup_choose)) }
        Row(
            Modifier.fillMaxWidth()
                .toggleable(background, role = Role.Switch) { if (it) warning = true else onBackground(false) }
                .heightIn(min = 56.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Text(stringResource(R.string.background_backup), Modifier.weight(1f))
            Switch(background, null)
        }
    }
    if (warning) {
        ConfirmDialog(
            stringResource(R.string.background_backup),
            stringResource(R.string.background_backup_warning),
            { warning = false },
        ) { onBackground(true) }
    }
    folders.find { it.tree == moving }?.let { folder ->
        ConfirmDialog(
            stringResource(R.string.backup_move),
            stringResource(R.string.backup_move_warning),
            { moving = null },
        ) { onMove(folder.tree, true) }
    }
    folders.find { it.tree == leaving }?.let { folder ->
        AlertDialog(
            onDismissRequest = { leaving = null },
            title = { Text(stringResource(R.string.backup_stop_title, folder.name)) },
            text = { Text(stringResource(R.string.backup_stop_text)) },
            confirmButton = {
                TextButton(
                    onClick = {
                        leaving = null
                        onStop(folder.tree)
                    },
                ) { Text(stringResource(R.string.backup_stop)) }
            },
            dismissButton = { TextButton(onClick = { leaving = null }) { Text(stringResource(R.string.backup_keep)) } },
        )
    }
}

/** The switch moves only once the owner is confirmed, which also shows that the prompt works here. */
@Composable
private fun AppLockRow(lock: AppLock, ask: Ask) {
    val title = stringResource(R.string.app_lock)
    // A lock left on after the screen lock was removed can still be switched off.
    val usable = lock.canLock || lock.enabled
    var warning by rememberSaveable { mutableStateOf(false) }
    fun turn(on: Boolean) {
        if (lock.canLock) ask(title) { if (it) lock.set(on) } else lock.set(on)
    }
    Row(
        Modifier.fillMaxWidth()
            .toggleable(lock.enabled, enabled = usable, role = Role.Switch) { on ->
                // Before Android 13 the lock also blocks screenshots: said when it is switched on.
                if (on && Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) warning = true else turn(on)
            }
            .heightIn(min = 56.dp).padding(horizontal = 16.dp, vertical = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Column(Modifier.weight(1f)) {
            Text(title)
            // Only why the switch cannot be moved.
            if (!lock.canLock) {
                Text(
                    stringResource(R.string.app_lock_needs_screen_lock),
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    style = MaterialTheme.typography.bodySmall,
                )
            }
        }
        Switch(lock.enabled, null, enabled = usable)
    }
    if (warning) {
        ConfirmDialog(title, stringResource(R.string.app_lock_screenshots), { warning = false }) { turn(true) }
    }
}

@Composable
private fun Choices(options: List<Pair<String, Int>>, selected: String, onSelect: (String) -> Unit) {
    Column(Modifier.selectableGroup()) {
        for ((value, label) in options) {
            Row(
                Modifier.fillMaxWidth()
                    .selectable(value == selected, role = Role.RadioButton) { onSelect(value) }
                    .heightIn(min = 48.dp).padding(horizontal = 16.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                RadioButton(value == selected, null)
                Text(stringResource(label))
            }
        }
    }
}
