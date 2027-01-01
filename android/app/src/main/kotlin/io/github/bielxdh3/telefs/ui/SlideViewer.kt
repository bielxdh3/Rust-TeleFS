package io.github.bielxdh3.telefs.ui

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import androidx.compose.foundation.Image
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.material3.Card
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.unit.dp
import io.github.bielxdh3.telefs.LeftOut
import io.github.bielxdh3.telefs.NO_EQUATION
import io.github.bielxdh3.telefs.R
import io.github.bielxdh3.telefs.sheets.Missing
import io.github.bielxdh3.telefs.sheets.Picture
import io.github.bielxdh3.telefs.sheets.Slide
import io.github.bielxdh3.telefs.sheets.Table
import io.github.bielxdh3.telefs.sheets.TextBlock
import io.github.bielxdh3.telefs.sheets.openPresentation
import io.github.bielxdh3.telefs.sheets.readPicture
import io.github.bielxdh3.telefs.sheets.readSlide
import io.github.bielxdh3.telefs.sheets.written
import java.io.File

/** The longest side a picture of a slide is decoded to. */
private const val PICTURE_SIDE = 1024

@Composable
internal fun Presentation(file: File) {
    val opened = read(file) { openPresentation(file) } ?: return Loading()
    val slides = opened.getOrNull() ?: return Unreadable()
    LazyColumn(
        Modifier.fillMaxSize(),
        contentPadding = PaddingValues(12.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        items(slides.size) { index ->
            Card(Modifier.fillMaxWidth()) {
                Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text(
                        stringResource(R.string.slide_number, index + 1, slides.size),
                        Modifier.semantics { heading() },
                        style = MaterialTheme.typography.labelLarge,
                    )
                    val slide = read(slides[index]) { readSlide(file, slides[index]) }
                    slide?.fold({ Content(file, it) }, { Unreadable() })
                }
            }
        }
    }
}

@Composable
private fun Content(file: File, slide: Slide) {
    val names = leftOutNames()
    fun marked(text: String) = text.replace(NO_EQUATION, "[${names.getValue(LeftOut.EQUATION)}]")
    for (block in slide.blocks) {
        when (block) {
            is TextBlock -> Column {
                val style = if (block.title) MaterialTheme.typography.titleLarge else MaterialTheme.typography.bodyLarge
                for (paragraph in block.paragraphs) {
                    val text = marked(paragraph.text)
                    Line(
                        if (paragraph.marker.isEmpty()) text else "${paragraph.marker} $text",
                        Modifier.padding(start = (paragraph.level * 16).dp),
                        style,
                    )
                }
            }
            is Table -> Cells(Table(block.rows.map { row -> row.map(::marked) }))
            is Picture -> Figure(file, block)
            is Missing -> Text("[${names.getValue(block.what)}]", style = MaterialTheme.typography.bodySmall)
        }
    }
    if (slide.notes.isNotEmpty()) {
        HorizontalDivider()
        Text(stringResource(R.string.slide_notes), style = MaterialTheme.typography.labelLarge)
        for (note in slide.notes) Line(marked(note), Modifier, MaterialTheme.typography.bodyMedium)
    }
}

/** A screen reader gets raised text written out, not run into what is beside it. */
@Composable
private fun Line(text: String, modifier: Modifier, style: TextStyle) {
    val spoken = written(text)
    val read = if (spoken == text) modifier else modifier.clearAndSetSemantics { contentDescription = spoken }
    Text(scripted(text), read, style = style)
}

@Composable
private fun Cells(table: Table) {
    val grid = MaterialTheme.colorScheme.outlineVariant
    val columns = table.rows.maxOf { it.size }
    Column {
        table.rows.forEachIndexed { row, cells ->
            Row(Modifier.height(IntrinsicSize.Min)) {
                for (column in 0 until columns) {
                    val text = cells.getOrElse(column) { "" }
                    val spoken = stringResource(
                        R.string.slide_cell,
                        row + 1,
                        column + 1,
                        written(text).ifEmpty { stringResource(R.string.sheet_empty) },
                    )
                    Text(
                        scripted(text),
                        Modifier.weight(1f)
                            .fillMaxHeight()
                            .border(1.dp, grid)
                            .clearAndSetSemantics { contentDescription = spoken }
                            .padding(6.dp),
                        style = MaterialTheme.typography.bodyMedium,
                    )
                }
            }
        }
    }
}

private fun decodePicture(file: File, part: String): Bitmap {
    val bytes = readPicture(file, part)
    val options = BitmapFactory.Options().apply { inJustDecodeBounds = true }
    BitmapFactory.decodeByteArray(bytes, 0, bytes.size, options)
    var sample = 1
    while (maxOf(options.outWidth, options.outHeight) / sample > PICTURE_SIDE) sample *= 2
    options.inJustDecodeBounds = false
    options.inSampleSize = sample
    // Null for the kinds Android cannot draw, such as EMF.
    return BitmapFactory.decodeByteArray(bytes, 0, bytes.size, options)!!
}

@Composable
private fun Figure(file: File, picture: Picture) {
    val decoded = read(picture.part) { decodePicture(file, picture.part).asImageBitmap() } ?: return
    val description = picture.description.ifEmpty { stringResource(R.string.slide_picture) }
    decoded.fold(
        { Image(it, description, Modifier.fillMaxWidth(), contentScale = ContentScale.FillWidth) },
        { Text(stringResource(R.string.slide_picture_not_shown, description), style = MaterialTheme.typography.bodySmall) },
    )
}
