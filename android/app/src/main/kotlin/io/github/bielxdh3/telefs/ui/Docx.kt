package io.github.bielxdh3.telefs.ui

import androidx.compose.foundation.Image
import androidx.compose.foundation.ScrollState
import androidx.compose.foundation.border
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.LinkAnnotation
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextLinkStyles
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.BaselineShift
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.withLink
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.TextUnit
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.em
import io.github.bielxdh3.telefs.DocxBlock
import io.github.bielxdh3.telefs.R
import io.github.bielxdh3.telefs.docxPicture
import io.github.bielxdh3.telefs.readDocx
import java.io.File

/** A Word document, read only. */
@Composable
internal fun Word(file: File) {
    val parsed = read(file) { readDocx(file) } ?: return Loading()
    val blocks = parsed.getOrNull() ?: return Unreadable()
    // The address of a tapped link, shown before anything opens it.
    var asking by rememberSaveable(file.path) { mutableStateOf<String?>(null) }
    // One per table, so that its rows move together.
    val scrolls = remember(file) { mutableMapOf<Int, ScrollState>() }
    SelectionContainer {
        LazyColumn(Modifier.fillMaxSize(), contentPadding = PaddingValues(16.dp, 8.dp)) {
            items(blocks) { Block(file, it, scrolls) { link -> asking = link } }
        }
    }
    val address = asking ?: return
    val opener = LocalUriHandler.current
    AlertDialog(
        onDismissRequest = { asking = null },
        title = { Text(stringResource(R.string.docx_link)) },
        text = { SelectionContainer { Text(address) } },
        confirmButton = {
            TextButton({
                asking = null
                // With no browser or mail app there is nothing to open it with.
                runCatching { opener.openUri(address) }
            }) { Text(stringResource(R.string.open_file)) }
        },
        dismissButton = { TextButton({ asking = null }) { Text(stringResource(R.string.cancel)) } },
    )
}

@Composable
private fun Block(file: File, block: DocxBlock, scrolls: MutableMap<Int, ScrollState>, ask: (String) -> Unit) {
    when (block) {
        is DocxBlock.Paragraph -> Paragraph(block, ask)
        is DocxBlock.Picture -> Picture(file, block)
        DocxBlock.PageBreak -> {
            val label = stringResource(R.string.docx_page_break)
            HorizontalDivider(Modifier.padding(vertical = 16.dp).semantics { contentDescription = label })
        }
        DocxBlock.Notes -> {
            HorizontalDivider(Modifier.padding(top = 16.dp, bottom = 8.dp))
            Text(
                stringResource(R.string.leftout_notes),
                Modifier.semantics { heading() },
                style = MaterialTheme.typography.labelLarge,
            )
        }
        is DocxBlock.Row -> {
            // At least wide enough to read; a table with many columns scrolls sideways.
            val column = maxOf((LocalConfiguration.current.screenWidthDp - 32).dp / block.columns, 96.dp)
            val scroll = scrolls.getOrPut(block.table) { ScrollState(0) }
            Row(Modifier.horizontalScroll(scroll).height(IntrinsicSize.Min)) {
                for (cell in block.cells) {
                    Column(
                        Modifier.width(column * cell.span).fillMaxHeight()
                            .border(1.dp, MaterialTheme.colorScheme.outlineVariant).padding(6.dp),
                    ) {
                        for (inner in cell.blocks) Block(file, inner, scrolls, ask)
                    }
                }
            }
        }
    }
}

@Composable
private fun Paragraph(paragraph: DocxBlock.Paragraph, ask: (String) -> Unit) {
    val linked = TextLinkStyles(SpanStyle(MaterialTheme.colorScheme.primary, textDecoration = TextDecoration.Underline))
    val names = leftOutNames()
    val text = buildAnnotatedString {
        for (span in paragraph.spans) {
            val lines = listOfNotNull(
                TextDecoration.Underline.takeIf { span.underline },
                TextDecoration.LineThrough.takeIf { span.strike },
            )
            val style = SpanStyle(
                fontWeight = FontWeight.Bold.takeIf { span.bold },
                fontStyle = FontStyle.Italic.takeIf { span.italic },
                textDecoration = if (lines.isEmpty()) null else TextDecoration.combine(lines),
                baselineShift = when (span.script) {
                    1 -> BaselineShift.Superscript
                    -1 -> BaselineShift.Subscript
                    else -> null
                },
                fontSize = if (span.script == 0) TextUnit.Unspecified else 0.75.em,
            )
            val shown = span.leftOut?.let { "[${names.getValue(it)}]" } ?: span.text
            val link = span.link
            if (link == null) {
                withStyle(style) { append(shown) }
            } else {
                withLink(LinkAnnotation.Clickable(link, linked) { ask(link) }) { withStyle(style) { append(shown) } }
            }
        }
    }
    val type = MaterialTheme.typography
    val style = when (paragraph.heading) {
        0 -> type.bodyLarge
        1 -> type.headlineSmall
        2 -> type.titleLarge
        3 -> type.titleMedium
        else -> type.titleSmall
    }
    // As wide as its text and no wider: a tap beside a link is not on it.
    val modifier = Modifier.padding(vertical = 4.dp)
    val spoken = if (paragraph.heading > 0) Modifier.semantics { heading() } else Modifier
    val marker = paragraph.marker
    if (marker == null && paragraph.level == 0) {
        Text(text, modifier.then(spoken), style = style)
    } else {
        Row(modifier.padding(start = (paragraph.level * 24).dp)) {
            if (marker != null) Text(marker, Modifier.widthIn(min = 32.dp).padding(end = 8.dp), style = style)
            Text(text, spoken, style = style)
        }
    }
}

@Composable
private fun Picture(file: File, picture: DocxBlock.Picture) {
    val entry = picture.entry
    // The photos' decoder reads a file: the picture is one only while it is decoded.
    val bitmap = if (entry == null) null else read(file to entry) {
        val copy = File.createTempFile("picture", null, file.parentFile)
        try {
            copy.writeBytes(docxPicture(file, entry))
            decodePhoto(copy).asImageBitmap()
        } finally {
            copy.delete()
        }
    }
    val image = bitmap?.getOrNull()
    if (image != null) {
        Image(
            image,
            picture.description.ifBlank { stringResource(R.string.docx_picture) },
            Modifier.fillMaxWidth().padding(vertical = 4.dp),
            alignment = Alignment.CenterStart,
            contentScale = ContentScale.Inside,
        )
    } else {
        // A height while loading too, or a list of pictures would compose all at once.
        Column(Modifier.heightIn(min = 120.dp)) {
            if (entry == null || bitmap != null) Text(stringResource(R.string.docx_picture_missing))
        }
    }
}
