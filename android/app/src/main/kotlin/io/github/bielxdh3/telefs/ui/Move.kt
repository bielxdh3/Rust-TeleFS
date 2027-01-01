package io.github.bielxdh3.telefs.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.wrapContentHeight
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import io.github.bielxdh3.telefs.AppState
import io.github.bielxdh3.telefs.Entry
import io.github.bielxdh3.telefs.R
import io.github.bielxdh3.telefs.archived

/** Every folder [entry] can go to, each by its path; the top of the drive is null. */
private fun targets(state: AppState, entry: Entry, top: String): List<Pair<Int?, String>> {
    val away = archived(state.entries)
    val folders = state.entries.filter { it.isFolder && it.id !in away }
    fun chain(folder: Entry) = generateSequence(folder) { at -> folders.find { it.id == at.parent } }.toList()
    val inside = folders.map(::chain).filterNot { path -> path.any { it.id == entry.id } }
        .map { path -> path.first().id to path.asReversed().joinToString(" / ") { it.name } }
        .sortedBy { it.second.lowercase() }
    return (listOf<Pair<Int?, String>>(null to top) + inside).filterNot { it.first == entry.parent }
}

/** Where several chosen items can go: any folder that is none of them nor inside one. */
@Composable
fun MoveSelectedDialog(state: AppState, onMove: (Int?) -> Unit, onClose: () -> Unit) {
    val away = archived(state.entries)
    val folders = state.entries.filter { it.isFolder && it.id !in away }
    fun chain(folder: Entry) = generateSequence(folder) { at -> folders.find { it.id == at.parent } }.toList()
    val inside = folders.map(::chain).filterNot { path -> path.any { it.id in state.selected } }
        .map { path -> path.first().id to path.asReversed().joinToString(" / ") { it.name } }
        .sortedBy { it.second.lowercase() }
    val targets = listOf<Pair<Int?, String>>(null to stringResource(R.string.my_drive)) + inside
    AlertDialog(
        onDismissRequest = onClose,
        title = { Text(stringResource(R.string.move)) },
        text = {
            LazyColumn {
                items(targets) { (id, path) ->
                    Text(
                        path,
                        Modifier.fillMaxWidth().clickable(role = Role.Button) {
                            onClose()
                            onMove(id)
                        }.heightIn(min = 48.dp).wrapContentHeight().padding(vertical = 8.dp),
                    )
                }
            }
        },
        confirmButton = { TextButton(onClose) { Text(stringResource(R.string.cancel)) } },
    )
}

@Composable
fun MoveDialog(state: AppState, entry: Entry, onMove: (Int?) -> Unit, onClose: () -> Unit) {
    val targets = targets(state, entry, stringResource(R.string.my_drive))
    AlertDialog(
        onDismissRequest = onClose,
        title = { Text(stringResource(R.string.move_to, entry.name)) },
        text = {
            LazyColumn {
                items(targets) { (id, path) ->
                    Text(
                        path,
                        Modifier.fillMaxWidth().clickable(role = Role.Button) {
                            onClose()
                            onMove(id)
                        }.heightIn(min = 48.dp).wrapContentHeight().padding(vertical = 8.dp),
                    )
                }
            }
        },
        confirmButton = { TextButton(onClose) { Text(stringResource(R.string.cancel)) } },
    )
}
