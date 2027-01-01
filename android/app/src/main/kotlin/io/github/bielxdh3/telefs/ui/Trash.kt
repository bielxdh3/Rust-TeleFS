package io.github.bielxdh3.telefs.ui

import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.AppState
import io.github.bielxdh3.telefs.R
import io.github.bielxdh3.telefs.Trashed
import io.github.bielxdh3.telefs.formatSize

/** The deleted files, each to be put back where it was, or all deleted for good. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
fun TrashScreen(model: AppModel, state: AppState) {
    val files = state.trash.orEmpty()
    val locale = LocalConfiguration.current.locales[0]
    if (state.emptyingTrash) {
        AlertDialog(
            onDismissRequest = model::keepTrash,
            shape = RoundedCornerShape(16.dp),
            title = { Text(stringResource(R.string.trash_empty_title)) },
            text = { Text(stringResource(R.string.trash_empty_text)) },
            confirmButton = {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    MainButton(stringResource(R.string.trash_keep), model::keepTrash)
                    OutlineButton(stringResource(R.string.trash_empty), model::emptyTrash, MaterialTheme.colorScheme.error)
                }
            },
        )
    }
    Column(Modifier.fillMaxSize()) {
        FlowRow(
            Modifier.fillMaxWidth().padding(horizontal = 4.dp, vertical = 8.dp),
            horizontalArrangement = Arrangement.SpaceBetween,
            itemVerticalAlignment = Alignment.CenterVertically,
        ) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                IconButton({ model.back() }) { Icon(Icons.back, stringResource(R.string.back)) }
                Title(stringResource(R.string.trash_title))
            }
            if (files.isNotEmpty()) {
                TextButton(model::askEmptyTrash) { Text(stringResource(R.string.trash_empty)) }
            }
        }
        if (state.catalogError) {
            Problem(Icons.close, stringResource(R.string.catalog_error)) {
                MainButton(stringResource(R.string.retry), model::retryCatalog)
            }
            return@Column
        }
        if (files.isEmpty()) {
            if (state.trashRead) {
                Note(stringResource(R.string.trash_nothing), Icons.trash)
            } else {
                CircularProgressIndicator(Modifier.align(Alignment.CenterHorizontally).padding(24.dp))
            }
        }
        val narrow = narrowScreen(LocalConfiguration.current.screenWidthDp, LocalDensity.current.fontScale)
        LazyColumn(Modifier.weight(1f)) {
            items(files, key = Trashed::id) { file ->
                ListRow(
                    file.path.substringAfterLast('/'),
                    "${formatSize(file.size, locale)} \u00b7 ${file.path}",
                    null,
                    { RowIcon(Icons.trash) },
                    below = narrow,
                    trailing = {
                        val restore = stringResource(R.string.restore_named, file.path.substringAfterLast('/'))
                        TextButton({ model.restoreTrashed(file.id) }, Modifier.semantics { contentDescription = restore }) {
                            Text(stringResource(R.string.trash_restore))
                        }
                    },
                )
                HorizontalDivider()
            }
        }
    }
}
