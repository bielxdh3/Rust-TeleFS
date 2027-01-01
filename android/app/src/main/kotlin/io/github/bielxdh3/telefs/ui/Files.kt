@file:OptIn(androidx.compose.foundation.ExperimentalFoundationApi::class)

package io.github.bielxdh3.telefs.ui

import androidx.compose.material3.Switch
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.border
import androidx.compose.ui.semantics.selected
import androidx.compose.foundation.combinedClickable
import android.provider.DocumentsContract
import android.content.Intent
import androidx.compose.runtime.remember
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.layout.ContentScale
import androidx.compose.foundation.Image
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TextField
import androidx.compose.material3.TextFieldDefaults
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.saveable.SaveableStateHolder
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.pickedFiles
import io.github.bielxdh3.telefs.AppState
import io.github.bielxdh3.telefs.Category
import io.github.bielxdh3.telefs.category
import io.github.bielxdh3.telefs.DriveNote
import io.github.bielxdh3.telefs.Entry
import io.github.bielxdh3.telefs.NEW_DRIVE_NAME
import io.github.bielxdh3.telefs.FileKind
import io.github.bielxdh3.telefs.R
import io.github.bielxdh3.telefs.archive
import io.github.bielxdh3.telefs.fileKind
import io.github.bielxdh3.telefs.filesIn
import io.github.bielxdh3.telefs.formatSize
import io.github.bielxdh3.telefs.itemsQuantity
import io.github.bielxdh3.telefs.monthLabel
import java.time.LocalDate
import java.time.format.DateTimeFormatter
import java.text.NumberFormat
import java.util.Locale
import android.text.format.DateFormat as AndroidDates

@Composable
fun OfflineBanner(offline: Boolean) {
    if (!offline) return
    Text(
        stringResource(R.string.offline),
        Modifier.fillMaxWidth().padding(start = 16.dp, end = 16.dp, bottom = 8.dp)
            .background(MaterialTheme.colorScheme.surfaceVariant, RoundedCornerShape(8.dp))
            .padding(horizontal = 12.dp, vertical = 8.dp)
            .semantics { liveRegion = LiveRegionMode.Polite },
        style = MaterialTheme.typography.bodySmall,
    )
}

/** One row, read by TalkBack as a single item. */
@Composable
fun ListRow(
    name: String,
    detail: String,
    onClick: (() -> Unit)?,
    leading: @Composable () -> Unit,
    below: Boolean = false,
    onLongClick: (() -> Unit)? = null,
    /** Whether the row is chosen; null outside a selection. */
    chosen: Boolean? = null,
    trailing: @Composable () -> Unit = {},
) {
    Row(
        Modifier.fillMaxWidth()
            .then(
                if (onClick == null) {
                    Modifier.semantics(mergeDescendants = true) {}
                } else {
                    Modifier.combinedClickable(role = Role.Button, onLongClick = onLongClick, onClick = onClick)
                },
            )
            .then(
                if (chosen == null) {
                    Modifier
                } else {
                    Modifier.semantics { selected = chosen }
                        .background(if (chosen) MaterialTheme.colorScheme.surfaceVariant else Color.Transparent)
                },
            )
            .heightIn(min = 60.dp)
            .padding(start = 16.dp, end = 8.dp, top = 8.dp, bottom = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(16.dp),
    ) {
        Box(Modifier.size(40.dp), contentAlignment = Alignment.Center) { leading() }
        Column(Modifier.weight(1f)) {
            Text(name, style = MaterialTheme.typography.titleMedium)
            Text(detail, color = MaterialTheme.colorScheme.onSurfaceVariant, style = MaterialTheme.typography.bodySmall)
            if (below) Row { trailing() }
        }
        if (!below) trailing()
    }
}

/** "Today", "Yesterday", "Dec 21", and the year once it is not this one. */
fun dayText(date: LocalDate, today: LocalDate, locale: Locale, todayText: String, yesterdayText: String): String = when (date) {
    today -> todayText
    today.minusDays(1) -> yesterdayText
    else -> {
        // The phone's own order of day and month for the language.
        val skeleton = if (date.year == today.year) "MMMd" else "yMMMd"
        DateTimeFormatter.ofPattern(AndroidDates.getBestDateTimePattern(locale, skeleton), locale).format(date)
    }
}

/** [dayText] for today, in the app's language. */
@Composable
fun day(date: LocalDate): String = dayText(
    date,
    LocalDate.now(),
    LocalConfiguration.current.locales[0],
    stringResource(R.string.today),
    stringResource(R.string.yesterday),
)

@Composable
fun DrivesScreen(model: AppModel, state: AppState) {
    var locking by remember { mutableStateOf(false) }
    if (locking) {
        PasswordDialog(
            stringResource(R.string.drive_create_password),
            stringResource(R.string.password_lost),
            false,
            { _, password, hint -> model.createDrive(password = password, hint = hint) },
        ) { locking = false }
    }
    var naming by rememberSaveable { mutableStateOf(false) }
    if (naming) {
        NameDialog(stringResource(R.string.drive_create), NEW_DRIVE_NAME, stringResource(R.string.create), { model.createDrive(it) }) {
            naming = false
        }
    }
    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(vertical = 16.dp)) {
        Row(Modifier.padding(horizontal = 4.dp), verticalAlignment = Alignment.CenterVertically) {
            if (state.switchingFrom != null) {
                IconButton({ model.back() }, Modifier.size(48.dp)) { Icon(Icons.back, stringResource(R.string.back)) }
            }
            Title(stringResource(R.string.drives_title), Modifier.padding(horizontal = 12.dp, vertical = 16.dp))
        }
        OfflineBanner(state.offline)
        // "No drive" is said only once the account was looked through: creating one then is safe.
        val none = state.drives.isEmpty() && state.found.isEmpty() && !state.searching &&
            !state.searchFailed
        if (none) {
            Note(stringResource(R.string.drives_empty), Icons.folder)
            Column(Modifier.padding(horizontal = 16.dp)) {
                MainButton(stringResource(R.string.drive_create), { naming = true })
                if (!state.demo) LinkButton(stringResource(R.string.drive_create_password), { locking = true })
            }
        }
        for (drive in state.drives) {
            val kind = stringResource(if (drive.encrypted) R.string.drive_encrypted else R.string.drive_private)
            ListRow(drive.name, kind, { model.openDrive(drive.id) }, { RowIcon(Icons.folder) })
        }
        Found(model, state)
    }
}

/** The drives in the account that are not on this phone, and how looking for them went. */
@Composable
private fun Found(model: AppModel, state: AppState) {
    val said = Modifier.padding(horizontal = 16.dp, vertical = 8.dp).semantics { liveRegion = LiveRegionMode.Polite }
    if (state.searching) {
        Text(stringResource(R.string.drive_searching), said, color = MaterialTheme.colorScheme.onSurfaceVariant)
    }
    state.addNote?.let {
        val text = when (it) {
            DriveNote.NotReady -> R.string.drive_not_ready
            DriveNote.Newer -> R.string.drive_newer
            else -> R.string.drive_add_failed
        }
        Text(stringResource(text), said, color = MaterialTheme.colorScheme.error)
    }
    if (state.searchFailed) {
        Text(stringResource(R.string.drive_search_failed), said, color = MaterialTheme.colorScheme.error)
        Column(Modifier.padding(horizontal = 16.dp)) {
            OutlineButton(stringResource(R.string.retry), model::discover)
            ProxyAdvice(model)
        }
    }
    if (state.found.isEmpty()) return
    Section(stringResource(R.string.drive_found))
    for (found in state.found) {
        val detail = when {
            !found.supported -> R.string.drive_unsupported
            state.adding == found.channelId -> R.string.drive_adding
            else -> R.string.drive_found_add
        }
        val add = { model.adopt(found.channelId) }.takeIf { found.supported && !state.offline }
        ListRow(found.name, stringResource(detail), add, { RowIcon(Icons.folder) })
    }
}

@Composable
fun FilesScreen(model: AppModel, state: AppState, lists: SaveableStateHolder = rememberSaveableStateHolder()) {
    val tiles = rememberTileSize()
    val locale = LocalConfiguration.current.locales[0]
    val entries = state.visible()
    val firstFile = entries.firstOrNull { !it.isFolder }?.id
    val folder = state.folder
    // An empty folder has nothing to total, as in the mockup.
    val emptyFolder = folder != null && state.entries.none { it.parent == folder.id }
    val resolver = LocalContext.current.contentResolver
    val picker = rememberLauncherForActivityResult(ActivityResultContracts.OpenMultipleDocuments()) { uris ->
        if (uris.isNotEmpty()) {
            model.addFiles { pickedFiles(resolver, uris) }
            model.select(io.github.bielxdh3.telefs.Tab.Uploads)
        }
    }
    val context = LocalContext.current
    val unnamed = stringResource(R.string.phone_folder)
    var sending by rememberSaveable { mutableStateOf<Pair<String, String>?>(null) }
    var zipping by rememberSaveable { mutableStateOf(false) }
    if (zipping) {
        // The chosen ones, or the folder that is open.
        val ids = state.selected.ifEmpty { setOfNotNull(state.folderId) }
        if (ids.isEmpty()) zipping = false else ZipDialog(model, state, ids) { zipping = false }
    }
    val folderPicker = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocumentTree()) { tree ->
        if (tree == null) return@rememberLauncherForActivityResult
        // Kept past a restart: a large file is sent in parts, read again later.
        context.contentResolver.takePersistableUriPermission(tree, Intent.FLAG_GRANT_READ_URI_PERMISSION)
        val name = DocumentsContract.getTreeDocumentId(tree).substringAfterLast(':').substringAfterLast('/')
        sending = tree.toString() to name.ifBlank { unnamed }
    }
    sending?.let { (tree, name) ->
        SendFolderDialog(
            onFiles = {
                sending = null
                model.sendFolder(tree, name)
            },
            onZip = {
                sending = null
                model.zipFolder(tree, name)
            },
            onClose = { sending = null },
            busy = state.zip != null,
        )
    }
    if (state.deletingFolder && folder != null) {
        AlertDialog(
            onDismissRequest = model::keepFolder,
            shape = RoundedCornerShape(16.dp),
            title = { Text(stringResource(R.string.delete_title)) },
            text = { Text(stringResource(R.string.delete_text, folder.name)) },
            confirmButton = {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    MainButton(stringResource(R.string.delete_keep), model::keepFolder)
                    OutlineButton(stringResource(R.string.delete_confirm), model::deleteFolder, MaterialTheme.colorScheme.error)
                }
            },
        )
    }
    // On a short screen the header, search and footer scroll with the list, or they leave it no room.
    val short = shortScreen(LocalConfiguration.current.screenHeightDp, LocalDensity.current.fontScale)
    val typing = keyboardOpen()
    var creating by rememberSaveable { mutableStateOf(false) }
    var renaming by rememberSaveable { mutableStateOf(false) }
    var moving by rememberSaveable { mutableStateOf(false) }
    var movingChosen by rememberSaveable { mutableStateOf(false) }
    var deletingChosen by rememberSaveable { mutableStateOf(false) }
    val choosing = state.selected.isNotEmpty()
    if (movingChosen && choosing) MoveSelectedDialog(state, model::moveSelected) { movingChosen = false }
    if (deletingChosen && choosing) {
        AlertDialog(
            onDismissRequest = { deletingChosen = false },
            shape = RoundedCornerShape(16.dp),
            title = { Text(pluralStringResource(R.plurals.delete_chosen, state.selected.size, state.selected.size)) },
            text = if (state.entries.none { it.parent in state.selected }) null else ({
                Text(stringResource(R.string.delete_chosen_folders))
            }),
            confirmButton = {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    MainButton(stringResource(R.string.cancel), { deletingChosen = false })
                    OutlineButton(
                        stringResource(R.string.delete_confirm),
                        {
                            deletingChosen = false
                            model.deleteSelected()
                        },
                        MaterialTheme.colorScheme.error,
                    )
                }
            },
        )
    }
    if (moving && folder != null) MoveDialog(state, folder, { model.move(folder.id, it) }) { moving = false }
    if (creating) {
        NameDialog(stringResource(R.string.new_folder), "", stringResource(R.string.create), model::createFolder) {
            creating = false
        }
    }
    if (renaming && folder != null) {
        NameDialog(
            stringResource(R.string.rename_folder),
            folder.name,
            stringResource(R.string.save),
            { model.rename(folder.id, it) },
        ) { renaming = false }
    }
    val header: @Composable () -> Unit = {
        if (choosing) Row(Modifier.heightIn(min = 64.dp).padding(horizontal = 4.dp), verticalAlignment = Alignment.CenterVertically) {
            IconButton(model::clearSelection) { Icon(Icons.close, stringResource(R.string.cancel)) }
            Title("${state.selected.size}", Modifier.weight(1f))
            if (!state.demo) ZipButton { zipping = true }
            IconButton({ movingChosen = true }) { Icon(Icons.move, stringResource(R.string.move)) }
            IconButton({ model.archive(state.selected) }) { Icon(Icons.archive, stringResource(R.string.archive)) }
            IconButton({ deletingChosen = true }) { Icon(Icons.trash, stringResource(R.string.delete_confirm)) }
        } else Row(Modifier.heightIn(min = 64.dp).padding(horizontal = 4.dp), verticalAlignment = Alignment.CenterVertically) {
            if (state.folder != null) {
                IconButton({ model.back() }) { Icon(Icons.back, stringResource(R.string.back)) }
            } else {
                Spacer(Modifier.width(12.dp))
            }
            Title(state.folder?.name ?: stringResource(R.string.my_drive), Modifier.weight(1f))
            if (!state.catalogError) {
                if (!state.demo) {
                    IconButton(model::refreshDrive) { Icon(Icons.refresh, stringResource(R.string.refresh)) }
                }
                if (!state.demo && !state.readOnly) {
                    IconButton({ folderPicker.launch(null) }) { Icon(Icons.upload, stringResource(R.string.send_folder)) }
                }
                if (!state.readOnly) {
                    IconButton({ creating = true }) { Icon(Icons.newFolder, stringResource(R.string.new_folder)) }
                }
            }
        }
        if (!choosing && state.folder != null && !state.catalogError) {
            Row(Modifier.fillMaxWidth().padding(horizontal = 4.dp), horizontalArrangement = Arrangement.End) {
                StarButton(model, state, state.folder!!.id)
                if (!state.demo) ZipButton { zipping = true }
                if (!state.readOnly) {
                    IconButton({ renaming = true }) { Icon(Icons.edit, stringResource(R.string.rename_folder)) }
                    IconButton({ moving = true }) { Icon(Icons.move, stringResource(R.string.move)) }
                    IconButton({ model.archive(setOf(state.folder!!.id)) }) {
                        Icon(Icons.archive, stringResource(R.string.archive))
                    }
                    IconButton(model::askDeleteFolder) { Icon(Icons.trash, stringResource(R.string.delete_folder)) }
                }
            }
            if (!state.demo) KeepFolder(model, state, state.folder!!.id)
        }
    }
    val search: @Composable () -> Unit = {
        OfflineBanner(state.offline)
        if (state.readOnly) Text(stringResource(R.string.drive_read_only), Modifier.padding(horizontal = 16.dp))
        // The search looks through the whole drive, so an empty folder keeps it.
        if (state.entries.isNotEmpty()) TextField(
            state.query,
            model::search,
            Modifier.fillMaxWidth().padding(start = 16.dp, end = 16.dp, bottom = 8.dp),
            placeholder = { Text(stringResource(R.string.search)) },
            leadingIcon = { Icon(Icons.search, null) },
            trailingIcon = if (state.query.isEmpty()) null else ({
                IconButton({ model.search("") }) { Icon(Icons.close, stringResource(R.string.clear_search)) }
            }),
            singleLine = true,
            shape = RoundedCornerShape(8.dp),
            colors = TextFieldDefaults.colors(
                focusedContainerColor = MaterialTheme.colorScheme.surfaceVariant,
                unfocusedContainerColor = MaterialTheme.colorScheme.surfaceVariant,
                unfocusedIndicatorColor = Color.Transparent,
            ),
        )
    }
    // Left out while typing: it would sit over the results.
    val footer: @Composable () -> Unit = {
        HorizontalDivider()
        Row(
            Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            val files = state.entries.filter { !it.isFolder }
            if (emptyFolder) {
                Spacer(Modifier.weight(1f))
            } else {
                Text(
                    pluralStringResource(
                        R.plurals.used_files,
                        files.size,
                        formatSize(files.sumOf { it.size }, locale),
                        NumberFormat.getIntegerInstance(locale).format(files.size),
                    ),
                    Modifier.weight(1f),
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    style = MaterialTheme.typography.bodySmall,
                )
            }
            // Nothing can be sent to a drive that only reads.
            if (!state.readOnly) {
                Button(
                    {
                        // The system's own picker: it grants each chosen file, so no storage permission.
                        picker.launch(arrayOf("*/*"))
                    },
                    Modifier.heightIn(min = 48.dp),
                    shape = RoundedCornerShape(8.dp),
                ) {
                    Icon(Icons.upload, null)
                    Spacer(Modifier.width(8.dp))
                    Text(stringResource(R.string.upload))
                }
            }
        }
    }
    Column(Modifier.fillMaxSize()) {
        if (state.catalogError) {
            header()
            Problem(Icons.close, stringResource(R.string.catalog_error)) {
                MainButton(stringResource(R.string.retry), model::retryCatalog)
            }
            return@Column
        }
        if (!short) {
            header()
            search()
        }
        // One saved scroll position for each folder.
        lists.SaveableStateProvider("${state.drive?.id}/${state.folderId}") {
            // A keyed list follows the item on top: after another order, search or new folder, it has
            // to start from the top again, or what moved above that item is out of sight.
            val list = rememberLazyListState()
            val order = "${state.byName}|${state.query}|${entries.filter { it.isFolder }.map { it.id }}"
            var shown by rememberSaveable { mutableStateOf(order) }
            LaunchedEffect(order) {
                if (order != shown) {
                    shown = order
                    list.scrollToItem(0)
                }
            }
            LazyColumn(Modifier.weight(1f).then(if (state.photoGrid) Modifier.pinchTiles(tiles) else Modifier), list) {
                if (short) {
                    item(key = "header") { header() }
                    item(key = "search") { search() }
                }
                if (entries.isEmpty()) {
                    item {
                        val text = when {
                            state.query.isNotBlank() -> R.string.search_empty
                            state.folder != null -> R.string.folder_empty
                            else -> R.string.drive_empty
                        }
                        Note(stringResource(text), if (state.query.isNotBlank()) Icons.search else Icons.folder)
                    }
                }
                if (state.photoGrid) {
                    photos(model, state, locale, tiles.columns)
                } else items(entries, key = Entry::id) { entry ->
                    // Folders come first, so the first file starts the files section.
                    if (entry.id == firstFile) {
                        Row(Modifier.fillMaxWidth().padding(end = 8.dp), verticalAlignment = Alignment.CenterVertically) {
                            Text(
                                stringResource(R.string.tab_files),
                                Modifier.weight(1f).padding(start = 16.dp).semantics { heading() },
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                                style = MaterialTheme.typography.labelMedium,
                            )
                            val sort = stringResource(if (state.byName) R.string.sort_name else R.string.sort_newest)
                            val spoken = stringResource(R.string.sorted_by, sort)
                            val change = stringResource(R.string.change_order)
                            TextButton(
                                model::toggleSort,
                                Modifier.heightIn(min = 48.dp).semantics {
                                    contentDescription = spoken
                                    // Only names the tap; the button keeps its own action.
                                    onClick(label = change, action = null)
                                },
                                shape = RoundedCornerShape(8.dp),
                                colors = ButtonDefaults.textButtonColors(contentColor = MaterialTheme.colorScheme.onSurfaceVariant),
                            ) {
                                // The button's description already says it.
                                Text(sort, Modifier.clearAndSetSemantics {})
                                Icon(Icons.sort, null, Modifier.padding(start = 4.dp).size(16.dp))
                            }
                        }
                    }
                    if (entry.isFolder) {
                        val count = state.entries.count { it.parent == entry.id }
                        val items = pluralStringResource(R.plurals.items, itemsQuantity(count), count)
                        ListRow(
                            entry.name,
                            items,
                            { if (choosing) model.toggleSelect(entry.id) else model.open(entry.id) },
                            { RowIcon(Icons.folder) },
                            onLongClick = { model.toggleSelect(entry.id) },
                            chosen = (entry.id in state.selected).takeIf { choosing },
                        )
                    } else {
                        var detail = "${formatSize(entry.size, locale)} · ${day(entry.modified)}"
                        // A file the demonstration "uploaded" says so in the folder too, connected or not.
                        val where = when {
                            entry.notSent -> R.string.demo_not_sent
                            !state.offline -> null
                            entry.onPhone -> R.string.on_phone
                            else -> R.string.cloud_only
                        }
                        if (where != null) detail += " · " + stringResource(where)
                        // A result from another folder says which one, so two of a name are told apart.
                        if (entry.parent != state.folderId) {
                            state.entries.find { it.id == entry.parent }?.let { detail += " · ${it.name}" }
                        }
                        ListRow(
                            entry.name,
                            detail,
                            { if (choosing) model.toggleSelect(entry.id) else model.openFile(entry.id) },
                            { Thumbnail(entry.id, entry.name, state.demo) },
                            onLongClick = { model.toggleSelect(entry.id) },
                            chosen = (entry.id in state.selected).takeIf { choosing },
                        )
                    }
                    HorizontalDivider(Modifier.padding(start = 72.dp))
                }
                if (short && !typing) item(key = "footer") { footer() }
            }
        }
        if (!short && !typing) footer()
    }
}

/** Month headings over rows of square tiles. */
private fun LazyListScope.photos(model: AppModel, state: AppState, locale: Locale, columns: Int) {
    for ((month, photos) in state.photoMonths()) {
        item(key = month.toString()) { Section(monthLabel(month, locale, LocalDate.now().year)) }
        items(photos.chunked(columns), key = { it.first().id }) { row ->
            Row(Modifier.fillMaxWidth().padding(bottom = 2.dp), horizontalArrangement = Arrangement.spacedBy(2.dp)) {
                val choosing = state.selected.isNotEmpty()
                for (photo in row) {
                    PhotoTile(
                        photo,
                        state,
                        Modifier.weight(1f),
                        onLongClick = { model.toggleSelect(photo.id) },
                        chosen = (photo.id in state.selected).takeIf { choosing },
                    ) { if (choosing) model.toggleSelect(photo.id) else model.openFile(photo.id) }
                }
                repeat(columns - row.size) { Spacer(Modifier.weight(1f)) }
            }
        }
    }
}

/** TalkBack reads the file's name, and offline whether it can be opened. */
@Composable
fun PhotoTile(
    photo: Entry,
    state: AppState,
    modifier: Modifier,
    onLongClick: (() -> Unit)? = null,
    chosen: Boolean? = null,
    onClick: () -> Unit,
) {
    val offline = state.offline
    var label = photo.name
    if (photo.notSent) label += ", " + stringResource(R.string.demo_not_sent)
    else if (offline) label += ", " + stringResource(if (photo.onPhone) R.string.on_phone else R.string.cloud_only)
    Box(
        modifier.aspectRatio(1f)
            .combinedClickable(role = Role.Button, onLongClick = onLongClick, onClick = onClick)
            .semantics {
                contentDescription = label
                if (chosen != null) selected = chosen
            }
            .then(if (chosen == true) Modifier.border(3.dp, MaterialTheme.colorScheme.primary) else Modifier),
        contentAlignment = Alignment.Center,
    ) {
        val kind = category(photo.name)
        val picture = thumbnail(photo.id, kind == Category.Photos && !state.demo)
        if (picture != null) {
            Image(picture, null, Modifier.fillMaxSize().testTag("thumbnail"), contentScale = ContentScale.Crop)
        } else if (kind == Category.Photos && state.demo) {
            Picture(photo.id, Modifier.fillMaxSize())
        } else {
            Box(Modifier.fillMaxSize().background(MaterialTheme.colorScheme.surfaceVariant))
            if (kind == Category.Videos) {
                Icon(Icons.play, null, tint = MaterialTheme.colorScheme.onSurfaceVariant)
            } else {
                Thumbnail(photo.id, photo.name, state.demo)
            }
        }
        // Without a picture of its own, a real file is told apart only by its name.
        if (picture == null && !state.demo) {
            Text(
                photo.name,
                Modifier.align(Alignment.BottomCenter).padding(4.dp),
                style = MaterialTheme.typography.labelSmall,
                maxLines = 1,
                overflow = TextOverflow.MiddleEllipsis,
            )
        }
    }
}

@Composable
fun RowIcon(icon: ImageVector) = Icon(icon, null, tint = MaterialTheme.colorScheme.onSurfaceVariant)

@Composable
internal fun KeepFolder(model: AppModel, state: AppState, folder: Int) {
    var warning by rememberSaveable { mutableStateOf(false) }
    if (warning) {
        ConfirmDialog(
            stringResource(R.string.keep_offline),
            stringResource(R.string.keep_offline_unencrypted),
            { warning = false },
        ) { model.keepFolderOffline(folder, true) }
    }
    val on = folder in state.keptFolders
    Row(
        Modifier.fillMaxWidth()
            .toggleable(on, enabled = on || !state.offline, role = Role.Switch) {
                // The copies are not under the drive's password: asked before they are made.
                if (it && state.drive?.encrypted == true) warning = true
                else model.keepFolderOffline(folder, it)
            }
            .heightIn(min = 56.dp).padding(horizontal = 16.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Text(stringResource(R.string.keep_offline), Modifier.weight(1f))
        Switch(on, null)
    }
    if (on && state.filesIn(folder).any { it.id in state.unkept }) {
        Text(
            stringResource(R.string.keep_folder_failed),
            Modifier.padding(horizontal = 16.dp),
            color = MaterialTheme.colorScheme.error,
        )
    }
}
