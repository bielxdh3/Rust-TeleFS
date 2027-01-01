package io.github.bielxdh3.telefs.ui

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.selection.toggleable
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Checkbox
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.Archive
import io.github.bielxdh3.telefs.Entry
import io.github.bielxdh3.telefs.MAX_ZIP_ENTRIES
import io.github.bielxdh3.telefs.R
import io.github.bielxdh3.telefs.Refusal
import io.github.bielxdh3.telefs.Unzipper
import io.github.bielxdh3.telefs.Unzipping
import io.github.bielxdh3.telefs.ZipListing
import io.github.bielxdh3.telefs.ZipRefused
import io.github.bielxdh3.telefs.formatSize
import io.github.bielxdh3.telefs.listZip
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

private fun message(reason: Refusal) = when (reason) {
    Refusal.Damaged -> R.string.zip_damaged
    Refusal.Password -> R.string.zip_password
    Refusal.TooMany -> R.string.zip_too_many
    Refusal.TooBig -> R.string.zip_too_big
    Refusal.NoSpace -> R.string.zip_no_space
    Refusal.Names -> R.string.zip_names
    Refusal.Failed -> R.string.unzip_failed
}

/** What is in the ZIP [file], read through [open], with the way to extract all of it or what is marked. */
@Composable
fun ZipList(model: AppModel, file: Entry?, open: () -> Archive, onExtract: () -> Unit = {}) {
    val listing = produceState<Result<ZipListing>?>(null, file?.id) {
        value = withContext(Dispatchers.IO) { runCatching { open().use(::listZip) } }
    }.value ?: return
    val locale = LocalConfiguration.current.locales[0]
    var chosen by rememberSaveable(file?.id) { mutableStateOf(IntArray(0)) }
    val extracts = file != null && !model.state.demo && !model.state.readOnly
    listing.fold(
        { zip ->
            Column(Modifier.fillMaxSize()) {
                if (extracts) {
                    Column(Modifier.padding(horizontal = 16.dp, vertical = 8.dp)) {
                        MainButton(
                            if (chosen.isEmpty()) {
                                stringResource(R.string.extract_all)
                            } else {
                                stringResource(R.string.extract_marked, chosen.size)
                            },
                            {
                                model.extract(file!!, chosen.takeIf { it.isNotEmpty() }?.toSet(), { open() })
                                onExtract()
                            },
                        )
                    }
                }
                if (zip.more) {
                    Text(stringResource(R.string.unzip_partial, MAX_ZIP_ENTRIES), Modifier.padding(16.dp, 8.dp))
                }
                LazyColumn(Modifier.weight(1f).fillMaxWidth()) {
                    itemsIndexed(zip.items) { index, item ->
                        val marked = index in chosen
                        val row = if (extracts) {
                            Modifier.toggleable(marked, role = Role.Checkbox) {
                                chosen = if (it) chosen + index else chosen.filter { at -> at != index }.toIntArray()
                            }
                        } else {
                            Modifier.semantics(mergeDescendants = true) {}
                        }
                        Row(
                            Modifier.fillMaxWidth().then(row).heightIn(min = 56.dp).padding(16.dp, 8.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Column(Modifier.weight(1f)) {
                                Text(item.name)
                                if (!item.directory) {
                                    Text(formatSize(item.size, locale), style = MaterialTheme.typography.bodySmall)
                                }
                            }
                            if (extracts) Checkbox(marked, null)
                        }
                        HorizontalDivider()
                    }
                }
            }
        },
        {
            val reason = (it as? ZipRefused)?.reason
            Text(stringResource(reason?.let(::message) ?: R.string.cannot_show), Modifier.padding(16.dp))
        },
    )
}

/** The same list for a ZIP that has not been opened: the file's menu leads here. */
@Composable
fun ZipChooser(model: AppModel, file: Entry, onClose: () -> Unit) {
    Dialog(onClose, DialogProperties(usePlatformDefaultWidth = false)) {
        Surface(Modifier.fillMaxSize()) {
            Column {
                Row(Modifier.heightIn(min = 64.dp).padding(horizontal = 4.dp), verticalAlignment = Alignment.CenterVertically) {
                    IconButton(onClose) { Icon(Icons.back, stringResource(R.string.back)) }
                    Text(file.name, Modifier.weight(1f).semantics { heading() }, style = MaterialTheme.typography.titleMedium)
                }
                ZipList(model, file, { model.archive(file.id) }, onClose)
            }
        }
    }
}

/** The extraction under way, or what came of it. */
@Composable
fun UnzipDialog(unzip: Unzipper) {
    val state = unzip.state ?: return
    if (!state.ended) {
        AlertDialog(
            onDismissRequest = {},
            title = { Text(stringResource(R.string.extracting)) },
            text = {
                Column {
                    Text(state.name)
                    val done = if (state.total > 0) state.done.toFloat() / state.total else 0f
                    LinearProgressIndicator({ done }, Modifier.fillMaxWidth().padding(top = 12.dp))
                }
            },
            confirmButton = { TextButton(unzip::stop) { Text(stringResource(R.string.cancel)) } },
        )
        return
    }
    AlertDialog(
        onDismissRequest = unzip::close,
        title = { Text(state.name) },
        text = { Outcome(state) },
        confirmButton = { TextButton(unzip::close) { Text(stringResource(R.string.unzip_close)) } },
    )
}

@Composable
private fun Outcome(state: Unzipping) {
    LazyColumn(Modifier.heightIn(max = 360.dp)) {
        state.refusal?.let { item { Text(stringResource(message(it))) } }
        state.folder?.let { item { Text(stringResource(R.string.extract_folder, it)) } }
        if (state.extracted.isNotEmpty()) {
            item { Heading(stringResource(R.string.extract_done, state.extracted.size)) }
            items(state.extracted) { Text(it) }
        }
        if (state.left.isNotEmpty()) {
            item { Heading(stringResource(R.string.extract_left, state.left.size)) }
            items(state.left) { Text(it) }
        }
    }
}

@Composable
private fun Heading(text: String) =
    Text(text, Modifier.padding(top = 12.dp).semantics { heading() }, style = MaterialTheme.typography.titleSmall)
