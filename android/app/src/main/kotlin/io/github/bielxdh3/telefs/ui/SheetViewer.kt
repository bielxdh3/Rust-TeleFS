package io.github.bielxdh3.telefs.ui

import androidx.compose.foundation.gestures.Orientation
import androidx.compose.foundation.gestures.animateScrollBy
import androidx.compose.foundation.gestures.rememberScrollableState
import androidx.compose.foundation.gestures.scrollable
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.wrapContentWidth
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.SecondaryScrollableTabRow
import androidx.compose.material3.Tab
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.ScrollAxisRange
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.horizontalScrollAxisRange
import androidx.compose.ui.semantics.scrollBy
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import io.github.bielxdh3.telefs.R
import io.github.bielxdh3.telefs.sheets.Sheet
import io.github.bielxdh3.telefs.sheets.Words
import io.github.bielxdh3.telefs.sheets.columnName
import io.github.bielxdh3.telefs.sheets.openWorkbook
import io.github.bielxdh3.telefs.sheets.readSheet
import io.github.bielxdh3.telefs.sheets.written
import java.io.File
import kotlin.math.roundToInt
import kotlinx.coroutines.launch

/** The column of row numbers, in dp. */
private const val NUMBERS = 56

@Composable
internal fun Loading() = Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) { CircularProgressIndicator() }

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun Spreadsheet(file: File) {
    val words = Words(
        stringResource(R.string.sheet_true),
        stringResource(R.string.sheet_false),
        LocalConfiguration.current.locales[0],
    )
    val opened = read(file) { openWorkbook(file) } ?: return Loading()
    val book = opened.getOrNull()?.takeIf { it.sheets.isNotEmpty() } ?: return Unreadable()
    var selected by rememberSaveable(file.path) { mutableStateOf(0) }
    Column(Modifier.fillMaxSize()) {
        SecondaryScrollableTabRow(selected) {
            book.sheets.forEachIndexed { index, sheet ->
                Tab(index == selected, { selected = index }, text = { Text(sheet.name) })
            }
        }
        // Keyed, so that the sheet left behind is not shown while the next one is read.
        key(selected) {
            val sheet = read(file) { readSheet(file, book, selected, words) }
            when {
                sheet == null -> Loading()
                sheet.isFailure -> Unreadable()
                else -> Grid(sheet.getOrThrow())
            }
        }
    }
}

/** Only the rows and columns on screen are composed. */
@Composable
private fun Grid(sheet: Sheet) {
    val density = LocalDensity.current
    // Widths follow the text size, so that large text does not cut numbers short.
    val scale = density.fontScale.coerceAtLeast(1f)
    val lefts = remember(sheet, scale) {
        IntArray(sheet.columns + 1).also {
            for (column in 0 until sheet.columns) {
                val wide = ((sheet.longest[column] * 8 + 16).coerceIn(64, 240) * scale).toInt()
                // A hidden column has no width, and is not drawn.
                it[column + 1] = it[column] + if (column in sheet.hiddenColumns) 0 else wide
            }
        }
    }
    val height = (40 * scale).dp
    val rows = remember(sheet) { (0 until sheet.rows).filterNot(sheet.hiddenRows::contains) }
    val names = leftOutNames()
    val numbers = (NUMBERS * scale).toInt()
    Column(Modifier.fillMaxSize()) {
        if (sheet.cut) {
            Text(stringResource(R.string.sheet_cut), Modifier.padding(16.dp, 8.dp), style = MaterialTheme.typography.labelLarge)
        }
        if (sheet.hiddenRows.isNotEmpty() || sheet.hiddenColumns.isNotEmpty()) {
            Text(
                stringResource(R.string.leftout_hidden),
                Modifier.padding(16.dp, 8.dp),
                style = MaterialTheme.typography.labelLarge,
            )
        }
        if (sheet.leftOut.isNotEmpty()) {
            val marks = sheet.leftOut.map { (what, at) ->
                val name = names.getValue(what)
                if (at.isEmpty()) name else stringResource(R.string.leftout_at, name, at)
            }
            Text(marks.joinToString(", "), Modifier.padding(16.dp, 8.dp), style = MaterialTheme.typography.labelLarge)
        }
        BoxWithConstraints(Modifier.weight(1f).fillMaxWidth()) {
            val shown = maxWidth.value - numbers
            val most = with(density) { (lefts.last() - shown).coerceAtLeast(0f).dp.toPx() }
            var offset by rememberSaveable(sheet.rows, sheet.columns) { mutableStateOf(0f) }
            val scroll = rememberScrollableState { delta ->
                val old = offset
                offset = (old + delta).coerceIn(0f, most)
                offset - old
            }
            val scope = rememberCoroutineScope()
            val start = offset / density.density
            val first = (0 until sheet.columns).firstOrNull { lefts[it + 1] > start } ?: 0
            var after = first
            while (after < sheet.columns && lefts[after] < start + shown) after++
            val across = Modifier.offset { IntOffset(-offset.roundToInt(), 0) }
            Column(
                Modifier.fillMaxSize()
                    .scrollable(scroll, Orientation.Horizontal, reverseDirection = true)
                    .semantics {
                        horizontalScrollAxisRange = ScrollAxisRange({ offset }, { most })
                        scrollBy { x, _ ->
                            scope.launch { scroll.animateScrollBy(x) }
                            true
                        }
                    },
            ) {
                Row(Modifier.height(height)) {
                    Box(Modifier.width(numbers.dp))
                    Box(Modifier.weight(1f).clipToBounds()) {
                        for (column in first until after) {
                            if (column in sheet.hiddenColumns) continue
                            Cell(columnName(column), lefts[column], lefts[column + 1] - lefts[column], height, across, header = true)
                        }
                    }
                }
                LazyColumn(Modifier.weight(1f).fillMaxWidth()) {
                    items(rows.size) { index ->
                        val row = rows[index]
                        Row(Modifier.height(height)) {
                            Cell("${row + 1}", 0, numbers, height, Modifier, header = true)
                            Box(Modifier.weight(1f).clipToBounds()) {
                                val merged = sheet.merges.filter { row in it.top..it.bottom }
                                var column = first
                                while (column < after) {
                                    val merge = merged.firstOrNull { column in it.left..it.right }
                                    val left = merge?.left ?: column
                                    val right = merge?.right ?: column
                                    val width = lefts[right + 1] - lefts[left]
                                    if (width == 0) {
                                        column = right + 1
                                        continue
                                    }
                                    // The rows a merge covers below its first one are blank and silent.
                                    val covered = merge != null && index > 0 && rows[index - 1] >= merge.top
                                    val text = if (covered) "" else sheet.text(row, left)
                                    val spoken = if (covered) {
                                        null
                                    } else {
                                        stringResource(
                                            R.string.sheet_cell,
                                            row + 1,
                                            columnName(left),
                                            written(text).ifEmpty { stringResource(R.string.sheet_empty) },
                                        )
                                    }
                                    Cell(
                                        text,
                                        lefts[left],
                                        width,
                                        height,
                                        across,
                                        spoken = spoken,
                                        line = merge == null || index == rows.lastIndex || rows[index + 1] > merge.bottom,
                                    )
                                    column = right + 1
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun Cell(
    text: String,
    left: Int,
    width: Int,
    height: androidx.compose.ui.unit.Dp,
    across: Modifier,
    header: Boolean = false,
    spoken: String? = text.takeIf { header },
    line: Boolean = true,
) {
    val grid = MaterialTheme.colorScheme.outlineVariant
    val fill = if (header) MaterialTheme.colorScheme.surfaceVariant else MaterialTheme.colorScheme.surface
    val at = with(LocalDensity.current) { left.dp.roundToPx() }
    Box(
        across.offset { IntOffset(at, 0) }
            // A merged cell may be wider than the screen.
            .wrapContentWidth(Alignment.Start, unbounded = true)
            .width(width.dp)
            .height(height)
            .background(fill)
            .drawBehind {
                drawLine(grid, Offset(size.width, 0f), Offset(size.width, size.height))
                if (line) drawLine(grid, Offset(0f, size.height), Offset(size.width, size.height))
            }
            .clearAndSetSemantics { if (spoken != null) contentDescription = spoken },
        contentAlignment = Alignment.CenterStart,
    ) {
        Text(
            scripted(text),
            Modifier.padding(horizontal = 8.dp),
            style = MaterialTheme.typography.bodyMedium,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}
