package io.github.bielxdh3.telefs.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import io.github.bielxdh3.telefs.ARCHIVE_MARK
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.AppState
import io.github.bielxdh3.telefs.Entry
import io.github.bielxdh3.telefs.R
import io.github.bielxdh3.telefs.archiveRoot
import io.github.bielxdh3.telefs.deleteArchived
import io.github.bielxdh3.telefs.folded
import io.github.bielxdh3.telefs.formatSize
import io.github.bielxdh3.telefs.itemsQuantity
import io.github.bielxdh3.telefs.keepArchiveNote
import io.github.bielxdh3.telefs.named
import io.github.bielxdh3.telefs.openArchive
import io.github.bielxdh3.telefs.putBack

/** What was archived, folder by folder: each item can be opened, put back or deleted. */
@Composable
fun ArchivedScreen(model: AppModel, state: AppState) {
    val root = archiveRoot(state.entries)?.id
    // A folder emptied and removed meanwhile gives way to the top.
    val folder = state.entries.find { it.isFolder && it.id == state.archive?.folder }
    val at = folder?.id ?: root
    val rows = if (root == null) emptyList() else state.entries
        .filter { it.parent == at && !(at == root && it.isFolder && it.named(ARCHIVE_MARK)) }
        .sortedWith(compareByDescending<Entry> { it.isFolder }.thenBy { folded(it.name) })
    val locale = LocalConfiguration.current.locales[0]
    var deleting by rememberSaveable { mutableStateOf<Int?>(null) }
    state.entries.find { it.id == deleting }?.let { item ->
        AlertDialog(
            onDismissRequest = { deleting = null },
            shape = RoundedCornerShape(16.dp),
            title = { Text(stringResource(if (item.isFolder) R.string.delete_title else R.string.delete_file_title)) },
            text = {
                val text = if (item.isFolder) R.string.delete_text else R.string.delete_file_text
                Text(stringResource(text, item.name))
            },
            confirmButton = {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    MainButton(stringResource(R.string.cancel), { deleting = null })
                    OutlineButton(
                        stringResource(R.string.delete_confirm),
                        {
                            deleting = null
                            model.deleteArchived(item.id)
                        },
                        MaterialTheme.colorScheme.error,
                    )
                }
            },
        )
    }
    Column(Modifier.fillMaxSize()) {
        Row(Modifier.padding(horizontal = 4.dp, vertical = 8.dp), verticalAlignment = Alignment.CenterVertically) {
            IconButton({ model.back() }) { Icon(Icons.back, stringResource(R.string.back)) }
            Title(folder?.name ?: stringResource(R.string.archive_title), Modifier.weight(1f))
        }
        OfflineBanner(state.offline)
        // A kept folder stays kept when archived, and this is the one place to let it go.
        if (folder != null && !state.demo) KeepFolder(model, state, folder.id)
        if (state.catalogError) {
            Problem(Icons.close, stringResource(R.string.catalog_error)) {
                MainButton(stringResource(R.string.retry), model::retryCatalog)
            }
            return@Column
        }
        if (rows.isEmpty()) Note(stringResource(R.string.archive_nothing), Icons.archive)
        val narrow = narrowScreen(LocalConfiguration.current.screenWidthDp, LocalDensity.current.fontScale)
        LazyColumn(Modifier.weight(1f)) {
            items(rows, key = Entry::id) { item ->
                val count = state.entries.count { it.parent == item.id }
                ListRow(
                    item.name,
                    if (item.isFolder) {
                        pluralStringResource(R.plurals.items, itemsQuantity(count), count)
                    } else {
                        "${formatSize(item.size, locale)} \u00b7 ${day(item.modified)}"
                    },
                    { if (item.isFolder) model.openArchive(item.id) else model.openFile(item.id) },
                    { if (item.isFolder) RowIcon(Icons.folder) else Thumbnail(item.id, item.name, state.demo) },
                    below = narrow,
                    trailing = {
                        if (!state.readOnly) Row {
                            IconButton({ model.putBack(item.id) }) {
                                Icon(Icons.unarchive, stringResource(R.string.archive_put_back))
                            }
                            IconButton({ deleting = item.id }) {
                                val label = if (item.isFolder) R.string.delete_folder else R.string.delete_file
                                Icon(Icons.trash, stringResource(label))
                            }
                        }
                    },
                )
                HorizontalDivider()
            }
        }
    }
}

/** Said when archiving is asked for and the name is the person's own. */
@Composable
fun ArchiveTakenDialog(model: AppModel) {
    AlertDialog(
        onDismissRequest = model::keepArchiveNote,
        shape = RoundedCornerShape(16.dp),
        title = { Text(stringResource(R.string.archive_taken_title)) },
        text = { Text(stringResource(R.string.archive_taken_text)) },
        confirmButton = { TextButton(model::keepArchiveNote) { Text(stringResource(R.string.archive_ok)) } },
    )
}
