package io.github.bielxdh3.telefs.ui

import android.content.Context
import androidx.activity.compose.LocalActivity
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.wrapContentHeight
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Checkbox
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.AppState
import io.github.bielxdh3.telefs.Entry
import io.github.bielxdh3.telefs.MainActivity
import io.github.bielxdh3.telefs.R
import io.github.bielxdh3.telefs.archiveRoot
import io.github.bielxdh3.telefs.archived
import io.github.bielxdh3.telefs.Version
import io.github.bielxdh3.telefs.VersionRules
import io.github.bielxdh3.telefs.VersionsNote
import io.github.bielxdh3.telefs.formatSize
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle
import kotlin.math.abs

/** Whether the difference in bytes is shown beside each version. */
private const val SHOW_CHANGE = "version_diff"

private fun message(note: VersionsNote) = when (note) {
    VersionsNote.ReadFailed -> R.string.versions_read_failed
    VersionsNote.SaveFailed -> R.string.versions_save_failed
    VersionsNote.RestoreFailed -> R.string.versions_restore_failed
    VersionsNote.Unconfirmed -> R.string.versions_unconfirmed
    VersionsNote.DeleteFailed -> R.string.versions_delete_failed
}

@Composable
private fun NoteLine(note: VersionsNote) = Text(
    stringResource(message(note)),
    Modifier.padding(horizontal = 16.dp, vertical = 4.dp).semantics { liveRegion = LiveRegionMode.Polite },
    color = MaterialTheme.colorScheme.error,
    style = MaterialTheme.typography.bodySmall,
)

/** The switch and, while it is on, one control for each rule. */
@Composable
fun VersionSettings(model: AppModel, state: AppState) {
    val versions = model.versions
    val drive = state.drive
    if (!versions.supported || drive == null || state.readOnly) return
    LaunchedEffect(drive.id) { versions.readRules() }
    versions.note?.let { NoteLine(it) }
    val rules = versions.rules ?: return
    var warning by rememberSaveable { mutableStateOf(false) }
    SwitchRow(R.string.versions_keep, rules.on) {
        if (it) warning = true else versions.save(rules.copy(on = false))
    }
    if (warning) {
        ConfirmDialog(
            stringResource(R.string.versions_keep),
            stringResource(R.string.versions_warning),
            { warning = false },
        ) { versions.save(rules.copy(on = true)) }
    }
    if (rules.on) Rules(rules, state, versions::save)
    HorizontalDivider()
}

@Composable
private fun Rules(rules: VersionRules, state: AppState, save: (VersionRules) -> Unit) {
    NumberRule(R.string.versions_per_file, rules.perFile.toLong()) { save(rules.copy(perFile = it!!.toInt())) }
    NumberRule(R.string.versions_minutes, rules.minutesApart.toLong(), least = 0) {
        save(rules.copy(minutesApart = it!!.toInt()))
    }
    NumberRule(R.string.versions_days, rules.days.toLong()) { save(rules.copy(days = it!!.toInt())) }
    NumberRule(R.string.versions_max, rules.maxBytes?.shr(20), optional = true) {
        save(rules.copy(maxBytes = it?.shl(20)))
    }
    Folders(rules, state, save)
    SwitchRow(R.string.versions_renames, rules.countRenames) { save(rules.copy(countRenames = it)) }
    val context = LocalContext.current
    val prefs = remember { context.getSharedPreferences(MainActivity.PREFS, Context.MODE_PRIVATE) }
    Advanced {
        fun include(extensions: Set<String>, yes: Boolean) =
            save(rules.copy(ignored = if (yes) rules.ignored - extensions else rules.ignored + extensions))
        SwitchRow(R.string.versions_include_log, "log" !in rules.ignored) { include(setOf("log"), it) }
        SwitchRow(R.string.versions_include_tmp, "tmp" !in rules.ignored && "temp" !in rules.ignored) {
            include(setOf("tmp", "temp"), it)
        }
        PrefRow(prefs, SHOW_CHANGE, false, R.string.versions_show_change)
    }
}

@Composable
private fun SwitchRow(label: Int, on: Boolean, change: (Boolean) -> Unit) {
    Row(
        Modifier.fillMaxWidth()
            .toggleable(on, role = Role.Switch, onValueChange = change)
            .heightIn(min = 56.dp).padding(horizontal = 16.dp, vertical = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Text(stringResource(label), Modifier.weight(1f))
        Switch(on, null)
    }
}

/**
 * Saved when editing ends, not as it is typed: on the way to 15, a 1 would prune versions.
 * What cannot be used puts the value back.
 */
@Composable
private fun NumberRule(label: Int, value: Long?, least: Long = 1, optional: Boolean = false, set: (Long?) -> Unit) {
    var text by rememberSaveable(value) { mutableStateOf(value?.toString().orEmpty()) }
    var focused by remember { mutableStateOf(false) }
    val focus = LocalFocusManager.current
    val activity = LocalActivity.current
    fun commit() {
        // Turning the phone is not the end of typing.
        if (activity?.isChangingConfigurations == true) return
        val typed = text.toLongOrNull()
        val usable = if (text.isEmpty()) optional else typed != null && typed >= least
        if (!usable) text = value?.toString().orEmpty() else if (typed != value) set(typed)
    }
    // Leaving the screen ends the editing too.
    val leave by rememberUpdatedState { commit() }
    DisposableEffect(Unit) { onDispose { leave() } }
    OutlinedTextField(
        text,
        { typed -> text = typed.filter { it in '0'..'9' }.take(6) },
        Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 4.dp)
            .onFocusChanged {
                if (focused && !it.isFocused) commit()
                focused = it.isFocused
            },
        label = { Text(stringResource(label)) },
        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number, imeAction = ImeAction.Done),
        keyboardActions = KeyboardActions(onDone = {
            commit()
            focus.clearFocus()
        }),
        singleLine = true,
    )
}

private fun path(folder: Entry, entries: List<Entry>, archive: Int?, archiveName: String): String {
    val name = if (folder.id == archive) archiveName else folder.name
    val parent = entries.find { it.id == folder.parent }
    return if (parent == null) name else "${path(parent, entries, archive, archiveName)}/$name"
}

@Composable
private fun Folders(rules: VersionRules, state: AppState, save: (VersionRules) -> Unit) {
    var choosing by rememberSaveable { mutableStateOf(false) }
    val top = archiveRoot(state.entries)?.id
    val away = archived(state.entries)
    val archiveName = stringResource(R.string.archive_title)
    // The archive's folders are not offered, except one chosen before it was archived: to be let go.
    val listed = state.entries.filter { it.isFolder && (it.id !in away || it.id in rules.folders) }
        .map { it.id to path(it, state.entries, top, archiveName) }.sortedBy { it.second }
    // The engine names only chosen folders that still exist: one not listed here is in the recycle
    // bin, and still holds the versions to where it was.
    val binned = stringResource(R.string.versions_folder_binned)
    val folders = listed + (rules.folders - listed.map { it.first }.toSet()).map { it to binned }
    val chosen = folders.filter { it.first in rules.folders }.map { it.second }.distinct().joinToString()
    Column(
        Modifier.fillMaxWidth().clickable(role = Role.Button) { choosing = true }
            .heightIn(min = 56.dp).padding(horizontal = 16.dp, vertical = 8.dp),
    ) {
        Text(stringResource(R.string.versions_folders))
        Text(
            chosen.ifEmpty { stringResource(R.string.versions_whole_drive) },
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            style = MaterialTheme.typography.bodySmall,
        )
    }
    if (!choosing) return
    AlertDialog(
        onDismissRequest = { choosing = false },
        shape = RoundedCornerShape(16.dp),
        title = { Text(stringResource(R.string.versions_folders)) },
        text = {
            Column(Modifier.verticalScroll(rememberScrollState())) {
                for ((id, name) in folders) {
                    val on = id in rules.folders
                    Row(
                        Modifier.fillMaxWidth()
                            .toggleable(on, role = Role.Checkbox) {
                                save(rules.copy(folders = if (it) (rules.folders + id).sorted() else rules.folders - id))
                            }
                            .heightIn(min = 48.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                    ) {
                        Checkbox(on, null)
                        Text(name, Modifier.weight(1f))
                    }
                }
            }
        },
        confirmButton = { TextButton({ choosing = false }) { Text(stringResource(R.string.versions_done)) } },
    )
}

/** The file screen's way to its versions. */
@Composable
fun VersionsButton(model: AppModel, state: AppState, file: Entry) {
    if (!model.versions.supported) return
    var open by rememberSaveable { mutableStateOf(false) }
    IconButton({ open = true }) { Icon(Icons.history, stringResource(R.string.versions_open)) }
    if (open) VersionsDialog(model, state, file) { open = false }
}

/** All the drive's earlier versions, offered beside the recycle bin. */
@Composable
fun EarlierVersionsRow(model: AppModel, state: AppState) {
    if (!model.versions.supported || state.drive == null) return
    var open by rememberSaveable { mutableStateOf(false) }
    Text(
        stringResource(R.string.versions_title),
        Modifier.fillMaxWidth().clickable(role = Role.Button) { open = true }
            .heightIn(min = 56.dp).wrapContentHeight().padding(horizontal = 16.dp),
    )
    HorizontalDivider()
    if (open) VersionsDialog(model, state, null) { open = false }
}

/** The versions of [file], or of the whole drive, over the screen that asked for them. */
@Composable
private fun VersionsDialog(model: AppModel, state: AppState, file: Entry?, close: () -> Unit) {
    val versions = model.versions
    val context = LocalContext.current
    val showChange = remember {
        context.getSharedPreferences(MainActivity.PREFS, Context.MODE_PRIVATE).getBoolean(SHOW_CHANGE, false)
    }
    // The ids of what is waiting for a yes.
    var restoring by rememberSaveable { mutableStateOf<Int?>(null) }
    var deleting by rememberSaveable { mutableStateOf<Int?>(null) }
    LaunchedEffect(file?.id) { versions.read(file?.id) }
    // The dialog's window would take the phone's density anew, not the one the screen is drawn at.
    val density = LocalDensity.current
    Dialog(close, DialogProperties(usePlatformDefaultWidth = false)) {
        CompositionLocalProvider(LocalDensity provides density) {
            Surface(Modifier.fillMaxSize()) {
                Column(Modifier.safeDrawingPadding()) {
                    Row(Modifier.padding(horizontal = 4.dp, vertical = 8.dp), verticalAlignment = Alignment.CenterVertically) {
                        IconButton(close) { Icon(Icons.back, stringResource(R.string.back)) }
                        Title(
                            if (file == null) stringResource(R.string.versions_title) else stringResource(R.string.versions_of, file.name),
                            Modifier.weight(1f),
                        )
                    }
                    val note = versions.note
                    if (note == VersionsNote.ReadFailed) {
                        Problem(Icons.close, stringResource(R.string.versions_read_failed)) {
                            MainButton(stringResource(R.string.retry), { versions.read(file?.id) })
                        }
                        return@Column
                    }
                    if (note != null) NoteLine(note)
                    val list = versions.list
                    if (list == null) {
                        CircularProgressIndicator(Modifier.align(Alignment.CenterHorizontally).padding(24.dp))
                    } else if (list.isEmpty()) {
                        Note(stringResource(R.string.versions_none), Icons.history)
                    } else {
                        LazyColumn(Modifier.weight(1f)) {
                            items(list, key = Version::id) { version ->
                                VersionRow(version, showChange, state.readOnly, { restoring = version.id }) {
                                    deleting = version.id
                                }
                                HorizontalDivider()
                            }
                        }
                    }
                }
            }
        }
    }
    versions.list?.find { it.id == restoring }?.let { version ->
        Confirm(
            R.string.versions_restore_title,
            stringResource(R.string.versions_restore_text, version.name),
            R.string.versions_restore,
            { restoring = null },
        ) { versions.restore(version, file?.id) { model.versionRestored(version) } }
    }
    versions.list?.find { it.id == deleting }?.let { version ->
        Confirm(
            R.string.versions_delete_title,
            stringResource(R.string.versions_delete_text),
            R.string.versions_delete,
            { deleting = null },
        ) { versions.delete(version, file?.id) }
    }
}

@Composable
private fun Confirm(title: Int, text: String, action: Int, close: () -> Unit, confirmed: () -> Unit) {
    AlertDialog(
        onDismissRequest = close,
        shape = RoundedCornerShape(16.dp),
        title = { Text(stringResource(title)) },
        text = { Text(text) },
        confirmButton = {
            TextButton(
                {
                    close()
                    confirmed()
                },
                Modifier.testTag("confirm"),
            ) { Text(stringResource(action)) }
        },
        dismissButton = { TextButton(close) { Text(stringResource(R.string.cancel)) } },
    )
}

@Composable
private fun VersionRow(version: Version, showChange: Boolean, readOnly: Boolean, restore: () -> Unit, delete: () -> Unit) {
    val locale = LocalConfiguration.current.locales[0]
    val date = DateTimeFormatter.ofLocalizedDateTime(FormatStyle.MEDIUM, FormatStyle.SHORT).withLocale(locale)
        .format(Instant.ofEpochMilli(version.savedMs).atZone(ZoneId.systemDefault()))
    val muted = MaterialTheme.colorScheme.onSurfaceVariant
    val small = MaterialTheme.typography.bodySmall
    Column(Modifier.fillMaxWidth().padding(start = 16.dp, end = 8.dp, top = 8.dp, bottom = 4.dp)) {
        Text(version.name, style = MaterialTheme.typography.titleMedium)
        if (version.path != version.name) Text(version.path, color = muted, style = small)
        Text("$date \u00b7 ${formatSize(version.size, locale)}", color = muted, style = small)
        val change = version.change
        if (showChange && change != null) Difference(change, formatSize(abs(change), locale))
        if (readOnly) return@Column
        val narrow = narrowScreen(LocalConfiguration.current.screenWidthDp, LocalDensity.current.fontScale)
        val restoreLabel = stringResource(R.string.versions_restore_label, version.name, date)
        val deleteLabel = stringResource(R.string.versions_delete_label, version.name, date)
        // Each button says which version it acts on: the rows' buttons look the same.
        val actions: @Composable () -> Unit = {
            TextButton(restore, Modifier.semantics { contentDescription = restoreLabel }) {
                Text(stringResource(R.string.versions_restore))
            }
            TextButton(delete, Modifier.semantics { contentDescription = deleteLabel }) {
                Text(stringResource(R.string.versions_delete), color = MaterialTheme.colorScheme.error)
            }
        }
        if (narrow) Column { actions() } else Row { actions() }
    }
}

/** More or fewer bytes: the sign says it, the colour only helps. */
@Composable
private fun Difference(change: Long, size: String) {
    val dark = MaterialTheme.colorScheme.surface.luminance() < 0.5f
    val green = if (dark) Color(0xFF7BD88F) else Color(0xFF1B6E2D)
    val spoken = when {
        change > 0 -> stringResource(R.string.versions_more, size)
        change < 0 -> stringResource(R.string.versions_less, size)
        else -> size
    }
    Text(
        when {
            change > 0 -> "+$size"
            change < 0 -> "\u2212$size"
            else -> size
        },
        Modifier.semantics { contentDescription = spoken },
        color = when {
            change > 0 -> green
            change < 0 -> MaterialTheme.colorScheme.error
            else -> MaterialTheme.colorScheme.onSurfaceVariant
        },
        style = MaterialTheme.typography.bodySmall,
    )
}
