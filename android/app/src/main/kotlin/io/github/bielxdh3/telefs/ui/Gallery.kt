package io.github.bielxdh3.telefs.ui

import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.size
import androidx.compose.material3.Icon
import androidx.compose.ui.platform.testTag
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material3.FilterChip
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
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.AppState
import io.github.bielxdh3.telefs.Category
import io.github.bielxdh3.telefs.R
import io.github.bielxdh3.telefs.albums
import io.github.bielxdh3.telefs.formatSize
import io.github.bielxdh3.telefs.gallery
import io.github.bielxdh3.telefs.itemsQuantity
import io.github.bielxdh3.telefs.monthLabel
import java.time.LocalDate
import java.time.YearMonth

private fun label(category: Category) = when (category) {
    Category.All -> R.string.category_all
    Category.Photos -> R.string.category_photos
    Category.Videos -> R.string.category_videos
    Category.Albums -> R.string.category_albums
    Category.Audio -> R.string.category_audio
    Category.Documents -> R.string.category_documents
    Category.Apps -> R.string.category_apps
    Category.Archives -> R.string.category_archives
    Category.Books -> R.string.category_books
    Category.Other -> R.string.category_other
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
fun GalleryScreen(model: AppModel, state: AppState) {
    val locale = LocalConfiguration.current.locales[0]
    var category by rememberSaveable { mutableStateOf(Category.All) }
    val size = rememberTileSize()
    val grid = category == Category.All || category == Category.Photos || category == Category.Videos
    Column(Modifier.fillMaxSize()) {
        // As tall without the size button as with it.
        // The button goes under the title when the two do not fit side by side.
        FlowRow(
            Modifier.fillMaxWidth().heightIn(min = 64.dp).padding(start = 16.dp, end = 4.dp),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalArrangement = Arrangement.Center,
            itemVerticalAlignment = Alignment.CenterVertically,
        ) {
            Title(stringResource(R.string.tab_gallery))
            if (grid) {
                val names = listOf(R.string.size_small, R.string.size_medium, R.string.size_large)
                TextButton({
                    size.set((size.index + 1) % TILE_SIZES.size)
                }) { Text(stringResource(R.string.grid_size, stringResource(names[size.index]))) }
            }
        }
        OfflineBanner(state.offline)
        Row(
            Modifier.horizontalScroll(rememberScrollState()).padding(horizontal = 16.dp),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            for (one in Category.entries) {
                FilterChip(
                    category == one,
                    { category = one },
                    { Text(stringResource(label(one))) },
                    // The tint alone is too faint to say which is chosen.
                    leadingIcon = if (category == one) {
                        ({ Icon(Icons.check, null, Modifier.size(18.dp).testTag("chip chosen")) })
                    } else {
                        null
                    },
                )
            }
        }
        val files = if (category == Category.Albums) emptyList() else state.gallery(category)
        val albums = if (category == Category.Albums) state.albums() else emptyList()
        if (files.isEmpty() && albums.isEmpty()) Note(stringResource(R.string.gallery_empty), Icons.folder)
        LazyColumn(Modifier.weight(1f).then(if (grid) Modifier.pinchTiles(size) else Modifier)) {
            if (grid) {
                val columns = size.columns
                for ((month, inMonth) in files.groupBy { YearMonth.from(it.modified) }) {
                    item(key = month.toString()) { Section(monthLabel(month, locale, LocalDate.now().year)) }
                    items(inMonth.chunked(columns), key = { it.first().id }) { row ->
                        Row(
                            Modifier.fillMaxWidth().padding(bottom = 2.dp),
                            horizontalArrangement = Arrangement.spacedBy(2.dp),
                        ) {
                            for (file in row) {
                                PhotoTile(file, state, Modifier.weight(1f)) { model.openFromGallery(file.id) }
                            }
                            repeat(columns - row.size) { Spacer(Modifier.weight(1f)) }
                        }
                    }
                }
            } else {
                items(albums, key = { it.first.id }) { (folder, count) ->
                    val detail = pluralStringResource(R.plurals.items, itemsQuantity(count), count)
                    ListRow(folder.name, detail, { model.openFromHome(folder.id) }, { RowIcon(Icons.folder) })
                }
                items(files, key = { it.id }) { file ->
                    ListRow(
                        file.name,
                        formatSize(file.size, locale),
                        { model.openFromGallery(file.id) },
                        { Thumbnail(file.id, file.name, state.demo) },
                    )
                }
            }
        }
    }
}
