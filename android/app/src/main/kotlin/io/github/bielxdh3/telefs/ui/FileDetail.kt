package io.github.bielxdh3.telefs.ui

import androidx.compose.ui.semantics.Role
import androidx.compose.material3.Switch
import androidx.compose.foundation.selection.toggleable
import androidx.compose.ui.layout.ContentScale
import androidx.compose.foundation.Image
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.getValue
import androidx.compose.material3.AlertDialog
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.AppState
import io.github.bielxdh3.telefs.Entry
import io.github.bielxdh3.telefs.FileKind
import io.github.bielxdh3.telefs.FileNote
import io.github.bielxdh3.telefs.R
import io.github.bielxdh3.telefs.archive
import io.github.bielxdh3.telefs.archiveRoot
import io.github.bielxdh3.telefs.archived
import io.github.bielxdh3.telefs.deleteArchived
import io.github.bielxdh3.telefs.putBack
import io.github.bielxdh3.telefs.extensionLabel
import io.github.bielxdh3.telefs.fileKind
import io.github.bielxdh3.telefs.formatSize

/** An invented, flat landscape standing in for a photo's own thumbnail. */
@Composable
fun Picture(id: Int, modifier: Modifier) {
    val (sky, hill, ground) = when (id % 3) {
        0 -> Triple(Color(0xFFD8D6CF), Color(0xFF9AA3A0), Color(0xFF65767A))
        1 -> Triple(Color(0xFFCDD3D2), Color(0xFF8F998D), Color(0xFF56624F))
        else -> Triple(Color(0xFFC7B79F), Color(0xFF9A6A47), Color(0xFF77806A))
    }
    Canvas(modifier.testTag("sample picture")) {
        val w = size.width
        val h = size.height
        drawRect(sky)
        drawCircle(Color(0xFFF3E6CC), h * 0.07f, Offset(w * 0.68f, h * 0.36f))
        val path = Path().apply {
            moveTo(0f, h * 0.68f)
            lineTo(w * 0.33f, h * 0.34f)
            lineTo(w * 0.62f, h * 0.66f)
            lineTo(w * 0.8f, h * 0.5f)
            lineTo(w, h * 0.7f)
            lineTo(w, h)
            lineTo(0f, h)
            close()
        }
        drawPath(path, hill)
        drawRect(ground, Offset(0f, h * 0.78f), Size(w, h * 0.22f))
    }
}

/** A picture for images, a page with the extension for the rest; the name beside it says the same. */
@Composable
fun Thumbnail(id: Int, name: String, sample: Boolean, load: Boolean = true) {
    val picture = thumbnail(id, load && !sample && fileKind(name) == FileKind.Image)
    if (picture != null) {
        Image(
            picture, null, Modifier.size(40.dp).clip(RoundedCornerShape(6.dp)).testTag("thumbnail"),
            contentScale = ContentScale.Crop,
        )
        return
    }
    // The demonstration draws its own; a real image without a picture gets the page.
    if (sample && fileKind(name) == FileKind.Image) {
        Picture(id, Modifier.size(40.dp).clip(RoundedCornerShape(6.dp)))
        return
    }
    // The page does not grow with the text size, so its letters do not either; the name beside it does.
    val (letters, line) = with(LocalDensity.current) { 9.dp.toSp() to 12.dp.toSp() }
    Box(
        Modifier.size(32.dp, 40.dp).border(1.dp, MaterialTheme.colorScheme.outline, RoundedCornerShape(4.dp))
            .clearAndSetSemantics {},
        contentAlignment = Alignment.BottomCenter,
    ) {
        Text(
            extensionLabel(name),
            Modifier.padding(bottom = 4.dp),
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            fontSize = letters,
            lineHeight = line,
            fontWeight = FontWeight.Bold,
        )
    }
}

@Composable
fun FileScreen(model: AppModel, state: AppState) {
    val file = state.file ?: return
    val locale = LocalConfiguration.current.locales[0]
    val date = day(file.modified)
    val muted = MaterialTheme.colorScheme.onSurfaceVariant
    val available = file.onPhone || !state.offline
    val config = LocalConfiguration.current
    val scale = LocalDensity.current.fontScale
    // Little room: the name leaves the fixed header and scrolls with the file.
    val scrolls = narrowScreen(config.screenWidthDp, scale) || shortScreen(config.screenHeightDp, scale)
    val name: @Composable (Modifier) -> Unit = { modifier ->
        Column(modifier) {
            Text(file.name, Modifier.semantics { heading() }, style = MaterialTheme.typography.titleMedium)
            Text(
                "${formatSize(file.size, locale)} · $date",
                color = muted,
                style = MaterialTheme.typography.bodySmall,
            )
        }
    }
    val below = Modifier.padding(horizontal = 16.dp, vertical = 8.dp)
    var renaming by rememberSaveable { mutableStateOf(false) }
    var deleting by rememberSaveable { mutableStateOf(false) }
    var moving by rememberSaveable { mutableStateOf(false) }
    var warning by rememberSaveable { mutableStateOf(false) }
    val held = file.id in archived(state.entries)
    if (warning) {
        ConfirmDialog(
            stringResource(R.string.keep_offline),
            stringResource(R.string.keep_offline_unencrypted),
            { warning = false },
        ) { model.keepOffline(file.id, true) }
    }
    if (moving) MoveDialog(state, file, { model.move(file.id, it) }) { moving = false }
    if (renaming) {
        NameDialog(
            stringResource(R.string.rename),
            file.name,
            stringResource(R.string.save),
            { model.rename(file.id, it) },
        ) { renaming = false }
    }
    if (deleting) {
        AlertDialog(
            onDismissRequest = { deleting = false },
            shape = RoundedCornerShape(16.dp),
            title = { Text(stringResource(R.string.delete_file_title)) },
            text = { Text(stringResource(R.string.delete_file_text, file.name)) },
            confirmButton = {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    MainButton(stringResource(R.string.delete_file_keep), { deleting = false })
                    OutlineButton(
                        stringResource(R.string.delete_confirm),
                        { if (held) model.deleteArchived(file.id) else model.deleteFile(file.id) },
                        MaterialTheme.colorScheme.error,
                    )
                }
            },
        )
    }
    Column(Modifier.fillMaxSize()) {
        Row(Modifier.heightIn(min = 64.dp).padding(horizontal = 4.dp), verticalAlignment = Alignment.CenterVertically) {
            IconButton({ model.back() }) { Icon(Icons.back, stringResource(R.string.back)) }
            if (scrolls) Spacer(Modifier.weight(1f)) else name(Modifier.weight(1f))
            if (available) {
                IconButton(model::share) { Icon(Icons.share, stringResource(R.string.share)) }
                IconButton(model::download, enabled = !state.offline) {
                    Icon(Icons.download, stringResource(R.string.download))
                }
            }
        }
        Row(Modifier.fillMaxWidth().padding(horizontal = 4.dp), horizontalArrangement = Arrangement.End) {
            if (!held) StarButton(model, state, file.id)
            VersionsButton(model, state, file)
            if (!state.readOnly) {
                if (held) {
                    IconButton({ model.putBack(file.id) }) {
                        Icon(Icons.unarchive, stringResource(R.string.archive_put_back))
                    }
                } else {
                    IconButton({ renaming = true }) { Icon(Icons.edit, stringResource(R.string.rename)) }
                    IconButton({ moving = true }) { Icon(Icons.move, stringResource(R.string.move)) }
                    IconButton({ model.archive(setOf(file.id)) }) {
                        Icon(Icons.archive, stringResource(R.string.archive))
                    }
                }
                IconButton({ deleting = true }) { Icon(Icons.trash, stringResource(R.string.delete_file)) }
            }
        }
        OfflineBanner(state.offline)
        if (!available) {
            if (scrolls) name(below)
            Problem(Icons.download, stringResource(R.string.need_connection), stringResource(R.string.need_connection_text))
            return@Column
        }
        Column(Modifier.weight(1f).verticalScroll(rememberScrollState())) {
            if (scrolls) name(below)
            if (!state.demo) {
                Column(Modifier.padding(horizontal = 16.dp, vertical = 8.dp)) {
                    MainButton(stringResource(R.string.open_file), model::openWith, enabled = !state.opening)
                    if (state.opening) LinearProgressIndicator(Modifier.fillMaxWidth().testTag("opening"))
                    Row(
                        Modifier.fillMaxWidth()
                            .toggleable(file.onPhone, enabled = file.onPhone || !state.offline, role = Role.Switch) {
                                // The copy is not under the drive's password: asked before it is made.
                                if (it && state.drive?.encrypted == true) warning = true
                                else model.keepOffline(file.id, it)
                            }
                            .heightIn(min = 56.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                    ) {
                        Text(stringResource(R.string.keep_offline), Modifier.weight(1f))
                        Switch(file.onPhone || state.keeping == file.id, null)
                    }
                    if (state.keeping == file.id) LinearProgressIndicator(Modifier.fillMaxWidth())
                }
            }
            // Both are samples: the app reads no picture or page from a real file yet.
            if (state.demo) Preview(file)
            listOfNotNull(state.saveNote, state.handOutNote).forEach {
                Text(
                    stringResource(
                        when (it) {
                            FileNote.Downloaded -> R.string.note_downloaded
                            FileNote.SaveFailed -> R.string.note_save_failed
                            FileNote.SaveOccupied -> R.string.note_save_occupied
                            FileNote.ShareFailed -> R.string.note_share_failed
                            FileNote.OpenFailed -> R.string.note_open_failed
                            FileNote.KeepFailed -> R.string.note_keep_failed
                        },
                    ),
                    Modifier.padding(16.dp).semantics { liveRegion = LiveRegionMode.Polite },
                    color = if (it == FileNote.Downloaded) muted else MaterialTheme.colorScheme.error,
                    style = MaterialTheme.typography.bodySmall,
                )
            }
            Column(Modifier.padding(horizontal = 16.dp, vertical = 8.dp)) {
                // The archive's own folder is not named: the screen's name stands for it.
                val top = archiveRoot(state.entries)?.id
                val parent = state.entries.find { it.id == file.parent && it.id != top }?.name
                val drive = stringResource(if (held) R.string.archive_title else R.string.my_drive)
                Fact(R.string.fact_folder, if (parent == null) drive else "$drive / $parent")
                val kind = fileKind(file.name)
                Fact(
                    R.string.fact_type,
                    when (kind) {
                        FileKind.Image -> stringResource(R.string.type_image, if (file.name.endsWith(".png", true)) "PNG" else "JPEG")
                        FileKind.Pdf -> stringResource(R.string.type_pdf)
                        FileKind.Sheet -> stringResource(R.string.type_sheet)
                        FileKind.Video -> stringResource(R.string.type_video)
                        FileKind.Other -> stringResource(R.string.type_other)
                    },
                )
                if (state.demo && kind == FileKind.Image) Fact(R.string.fact_size_px, "4000 × 3000")
                Fact(
                    R.string.on_phone,
                    stringResource(
                        when {
                            file.notSent -> R.string.demo_not_sent
                            file.onPhone -> R.string.downloaded
                            else -> R.string.cloud_only
                        },
                    ),
                )
            }
        }
    }
}

@Composable
private fun Preview(file: Entry) {
    if (fileKind(file.name) == FileKind.Image) {
        Picture(file.id, Modifier.fillMaxWidth().aspectRatio(4f / 3f))
        return
    }
    // A sample page: the fake drive has no contents to render.
    Column(
        Modifier.fillMaxWidth().padding(horizontal = 16.dp)
            .background(MaterialTheme.colorScheme.surfaceVariant, RoundedCornerShape(4.dp))
            .padding(24.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Text(file.name.substringBeforeLast('.'), style = MaterialTheme.typography.titleMedium)
        for (width in listOf(1f, 0.94f, 0.98f, 0.62f, 0.96f, 0.88f, 1f, 0.74f)) {
            Box(Modifier.fillMaxWidth(width).height(4.dp).background(MaterialTheme.colorScheme.outlineVariant))
        }
    }
}

@Composable
private fun Fact(label: Int, value: String) {
    Row(
        Modifier.fillMaxWidth().semantics(mergeDescendants = true) {}.padding(vertical = 12.dp),
        horizontalArrangement = Arrangement.spacedBy(16.dp),
    ) {
        Text(stringResource(label), color = MaterialTheme.colorScheme.onSurfaceVariant)
        Text(value, Modifier.weight(1f), textAlign = TextAlign.End)
    }
    HorizontalDivider()
}
