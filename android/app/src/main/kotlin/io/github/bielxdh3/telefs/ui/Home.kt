package io.github.bielxdh3.telefs.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import java.time.LocalDate
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.AppState
import io.github.bielxdh3.telefs.Entry
import io.github.bielxdh3.telefs.R
import io.github.bielxdh3.telefs.favorites
import io.github.bielxdh3.telefs.formatSize
import io.github.bielxdh3.telefs.recent
import io.github.bielxdh3.telefs.used

@Composable
fun HomeScreen(model: AppModel, state: AppState) {
    val locale = LocalConfiguration.current.locales[0]
    val used = state.used()
    val favorites = state.favorites()
    val recent = state.recent()
    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState())) {
        Title(stringResource(R.string.tab_home), Modifier.padding(16.dp))
        OfflineBanner(state.offline)
        Column(Modifier.padding(horizontal = 16.dp)) {
            Text(stringResource(R.string.used_drive, formatSize(used.total, locale)), fontWeight = FontWeight.Bold)
            val colors = MaterialTheme.colorScheme
            // The bar is decoration: the line under it says the same in words.
            Row(
                Modifier.fillMaxWidth().padding(vertical = 8.dp).height(10.dp)
                    .clip(RoundedCornerShape(5.dp)).background(colors.outlineVariant),
            ) {
                for ((size, color) in listOf(used.photos to colors.primary, used.videos to colors.outline, used.others to colors.onSurface)) {
                    if (size > 0) Box(Modifier.weight(size.toFloat()).fillMaxHeight().background(color))
                }
            }
            if (used.total > 0) {
                Text(
                    stringResource(
                        R.string.used_split,
                        formatSize(used.photos, locale),
                        formatSize(used.videos, locale),
                        formatSize(used.others, locale),
                    ),
                    color = colors.onSurfaceVariant,
                    style = MaterialTheme.typography.bodySmall,
                )
            }
        }
        if (favorites.isEmpty() && recent.isEmpty()) Note(stringResource(R.string.home_empty), Icons.star)
        if (favorites.isNotEmpty()) {
            Section(stringResource(R.string.favorites))
            for (entry in favorites) {
                val detail = if (entry.isFolder) stringResource(R.string.folder) else formatSize(entry.size, locale)
                Item(model, state, entry, detail)
            }
        }
        if (recent.isNotEmpty()) {
            Section(stringResource(R.string.recent))
            for (one in recent) {
                val text = if (one.opened) R.string.opened_on else R.string.changed_on
                var on = day(one.day)
                // "Today" and "Yesterday" are in the middle of the line here.
                if (one.day >= LocalDate.now().minusDays(1)) on = on.lowercase(locale)
                Item(model, state, one.entry, stringResource(text, on))
            }
        }
    }
}

@Composable
private fun Item(model: AppModel, state: AppState, entry: Entry, detail: String) = ListRow(
    entry.name,
    detail,
    { model.openFromHome(entry.id) },
    { if (entry.isFolder) RowIcon(Icons.folder) else Thumbnail(entry.id, entry.name, state.demo) },
)

@Composable
fun StarButton(model: AppModel, state: AppState, id: Int) {
    val on = id in state.stars
    androidx.compose.material3.IconButton({ model.toggleStar(id) }, Modifier.size(48.dp)) {
        Icon(
            if (on) Icons.starBold else Icons.star,
            stringResource(if (on) R.string.star_remove else R.string.star_add),
            tint = if (on) MaterialTheme.colorScheme.primary else androidx.compose.material3.LocalContentColor.current,
        )
    }
}
