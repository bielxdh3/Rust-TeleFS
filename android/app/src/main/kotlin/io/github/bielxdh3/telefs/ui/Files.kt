package io.github.bielxdh3.telefs.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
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
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.AppState
import io.github.bielxdh3.telefs.Entry
import io.github.bielxdh3.telefs.R
import io.github.bielxdh3.telefs.formatSize
import io.github.bielxdh3.telefs.itemsQuantity
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle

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
fun ListRow(icon: ImageVector, name: String, detail: String, onClick: (() -> Unit)?, trailing: @Composable () -> Unit = {}) {
    Row(
        Modifier.fillMaxWidth()
            .then(if (onClick == null) Modifier.semantics(mergeDescendants = true) {} else Modifier.clickable(role = Role.Button, onClick = onClick))
            .heightIn(min = 60.dp)
            .padding(start = 16.dp, end = 8.dp, top = 8.dp, bottom = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(16.dp),
    ) {
        Icon(icon, null, tint = MaterialTheme.colorScheme.onSurfaceVariant)
        Column(Modifier.weight(1f)) {
            Text(name, style = MaterialTheme.typography.titleMedium)
            Text(detail, color = MaterialTheme.colorScheme.onSurfaceVariant, style = MaterialTheme.typography.bodySmall)
        }
        trailing()
    }
}

@Composable
fun DrivesScreen(model: AppModel, state: AppState) {
    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(vertical = 16.dp)) {
        Title(stringResource(R.string.drives_title), Modifier.padding(16.dp))
        OfflineBanner(state.offline)
        if (state.drives.isEmpty()) {
            Note(stringResource(R.string.drives_empty), Icons.folder)
            Column(Modifier.padding(horizontal = 16.dp)) {
                MainButton(stringResource(R.string.drive_create), model::createDrive)
            }
        }
        for (drive in state.drives) {
            ListRow(Icons.folder, drive.name, stringResource(R.string.drive_private), { model.openDrive(drive.id) })
        }
    }
}

@Composable
fun FilesScreen(model: AppModel, state: AppState) {
    val locale = LocalConfiguration.current.locales[0]
    val date = DateTimeFormatter.ofLocalizedDate(FormatStyle.MEDIUM).withLocale(locale)
    val entries = state.visible()
    val firstFile = entries.firstOrNull { !it.isFolder }?.id
    Column(Modifier.fillMaxSize()) {
        Row(Modifier.heightIn(min = 64.dp).padding(horizontal = 4.dp), verticalAlignment = Alignment.CenterVertically) {
            if (state.folder != null) {
                IconButton({ model.back() }) { Icon(Icons.back, stringResource(R.string.back)) }
            } else {
                Spacer(Modifier.width(12.dp))
            }
            Title(state.folder?.name ?: stringResource(R.string.my_drive), Modifier.weight(1f))
        }
        OfflineBanner(state.offline)
        TextField(
            state.query,
            model::search,
            Modifier.fillMaxWidth().padding(start = 16.dp, end = 16.dp, bottom = 8.dp),
            placeholder = { Text(stringResource(R.string.search)) },
            leadingIcon = { Icon(Icons.search, null) },
            singleLine = true,
            shape = RoundedCornerShape(8.dp),
            colors = TextFieldDefaults.colors(
                focusedContainerColor = MaterialTheme.colorScheme.surfaceVariant,
                unfocusedContainerColor = MaterialTheme.colorScheme.surfaceVariant,
                unfocusedIndicatorColor = Color.Transparent,
            ),
        )
        LazyColumn(Modifier.weight(1f)) {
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
            items(entries, key = Entry::id) { entry ->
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
                        TextButton(
                            model::toggleSort,
                            Modifier.heightIn(min = 48.dp).semantics { contentDescription = spoken },
                            shape = RoundedCornerShape(8.dp),
                            colors = ButtonDefaults.textButtonColors(contentColor = MaterialTheme.colorScheme.onSurfaceVariant),
                        ) {
                            Text(sort)
                            Icon(Icons.sort, null, Modifier.padding(start = 4.dp).size(16.dp))
                        }
                    }
                }
                if (entry.isFolder) {
                    val count = state.entries.count { it.parent == entry.id }
                    ListRow(Icons.folder, entry.name, pluralStringResource(R.plurals.items, itemsQuantity(count), count), { model.open(entry.id) })
                } else {
                    var detail = "${formatSize(entry.size, locale)} · ${date.format(entry.modified)}"
                    if (state.offline) {
                        detail += " · " + stringResource(if (entry.onPhone) R.string.on_phone else R.string.cloud_only)
                    }
                    ListRow(Icons.file, entry.name, detail, null)
                }
                HorizontalDivider(Modifier.padding(start = 56.dp))
            }
        }
        HorizontalDivider()
        Row(
            Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Text(
                stringResource(R.string.used, formatSize(state.entries.sumOf { it.size }, locale)),
                Modifier.weight(1f),
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                style = MaterialTheme.typography.bodySmall,
            )
            Button(
                {
                    model.addUpload()
                    model.select(io.github.bielxdh3.telefs.Tab.Uploads)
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
