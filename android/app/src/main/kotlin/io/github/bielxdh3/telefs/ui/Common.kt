package io.github.bielxdh3.telefs.ui

import androidx.compose.runtime.remember
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.requiredSize
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.OutlinedButton
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Button
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.graphics.vector.PathParser
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.unit.dp
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.TextField
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.res.stringResource
import io.github.bielxdh3.telefs.R

// The mockup's stroke icons, 24 units.
private fun icon(path: String, width: Float = 1.5f) = ImageVector.Builder("icon", 24.dp, 24.dp, 24f, 24f).addPath(
    pathData = PathParser().parsePathString(path).toNodes(),
    stroke = SolidColor(Color.Black),
    strokeLineWidth = width,
    strokeLineCap = StrokeCap.Round,
    strokeLineJoin = StrokeJoin.Round,
).build()

object Icons {
    val archive = icon("M3.5 4.5h17V8h-17zM5 8v11.5h14V8M10 12h4")
    val unarchive = icon("M3.5 4.5h17V8h-17zM5 8v11.5h14V8M12 17v-5.5M9.5 14l2.5-2.5 2.5 2.5")
    // The selected tab draws its icon heavier.
    val folderBold = icon("M3.5 7.5a2 2 0 0 1 2-2h3.8l2 2.2h7.2a2 2 0 0 1 2 2v7.3a2 2 0 0 1-2 2h-13a2 2 0 0 1-2-2z", 2f)
    val uploadBold = icon("M12 16V4.5M7 9l5-5 5 5M5 19.5h14", 2f)
    val slidersBold = icon("M4 8h9M17 8h3M4 16h3M11 16h9M13 8a2 2 0 1 0 4 0a2 2 0 1 0-4 0M7 16a2 2 0 1 0 4 0a2 2 0 1 0-4 0", 2f)
    val home = icon("M4 11l8-7 8 7M6.5 9.5V20h11V9.5")
    val homeBold = icon("M4 11l8-7 8 7M6.5 9.5V20h11V9.5", 2f)
    val star = icon("M12 4l2.4 4.9 5.4.8-3.9 3.8.9 5.4-4.8-2.5-4.8 2.5.9-5.4-3.9-3.8 5.4-.8z")
    val starBold = icon("M12 4l2.4 4.9 5.4.8-3.9 3.8.9 5.4-4.8-2.5-4.8 2.5.9-5.4-3.9-3.8 5.4-.8z", 2.5f)
    val gallery = icon("M4 5h16v14H4zM4 16l5-5 4 4 3-3 4 4")
    val galleryBold = icon("M4 5h16v14H4zM4 16l5-5 4 4 3-3 4 4", 2f)
    val folder = icon("M3.5 7.5a2 2 0 0 1 2-2h3.8l2 2.2h7.2a2 2 0 0 1 2 2v7.3a2 2 0 0 1-2 2h-13a2 2 0 0 1-2-2z")
    val file = icon("M6.5 3.5h7l4.5 4.5v12.5h-11.5zM13.5 3.5v4.5h4.5")
    val upload = icon("M12 16V4.5M7 9l5-5 5 5M5 19.5h14")
    val check = icon("M5 12.5l4.5 4.5L19 7.5")
    val back = icon("M19 12H5.5M11 6l-6 6 6 6")
    val pause = icon("M9 6v12M15 6v12")
    val play = icon("M8 5.5 18 12 8 18.5z")
    val previous = icon("M18 6l-9 6 9 6zM6 6v12")
    val next = icon("M6 6l9 6-9 6zM18 6v12")
    val shuffle = icon("M4 7h3l10 10h3M4 17h3l3-3M14 10l3-3h3M17.5 4.5 20 7l-2.5 2.5M17.5 14.5 20 17l-2.5 2.5")
    val repeat = icon("M5 11V9a2 2 0 0 1 2-2h12M16.5 4.5 19 7l-2.5 2.5M19 13v2a2 2 0 0 1-2 2H5M7.5 14.5 5 17l2.5 2.5")
    val repeatOne = icon("M5 11V9a2 2 0 0 1 2-2h12M16.5 4.5 19 7l-2.5 2.5M19 13v2a2 2 0 0 1-2 2H5M7.5 14.5 5 17l2.5 2.5M11 11l1.5-1v5")
    val timer = icon("M5 13.5a7 7 0 1 0 14 0a7 7 0 1 0-14 0M12 10v3.5h2.5M10 3h4")
    val close = icon("M6.5 6.5l11 11M17.5 6.5l-11 11")
    val lock = icon("M6 11h12v9.5H6zM8.5 11V8a3.5 3.5 0 0 1 7 0v3")
    val sliders = icon("M4 8h9M17 8h3M4 16h3M11 16h9M13 8a2 2 0 1 0 4 0a2 2 0 1 0-4 0M7 16a2 2 0 1 0 4 0a2 2 0 1 0-4 0")
    val refresh = icon("M19 12a7 7 0 1 1-2-4.9M17.5 3.5v4h-4")
    val move = icon("M3.5 6.5h6l2 2h9v10h-17zM9 13.5h6M12.5 11l2.5 2.5-2.5 2.5")
    val search = icon("M4.5 10.5a6 6 0 1 0 12 0a6 6 0 1 0-12 0M15 15l5 5")
    val sort = icon("M12 5v14M7 14l5 5 5-5")
    val download = icon("M12 4v11.5M7 11l5 5 5-5M5 19.5h14")
    val share = icon("M15 5.5a2.5 2.5 0 1 0 5 0a2.5 2.5 0 1 0-5 0M4 12a2.5 2.5 0 1 0 5 0a2.5 2.5 0 1 0-5 0M15 18.5a2.5 2.5 0 1 0 5 0a2.5 2.5 0 1 0-5 0M8.7 10.7l6.6-3.9M8.7 13.3l6.6 3.9")
    val newFolder = icon("M3.5 7.5a2 2 0 0 1 2-2h3.8l2 2.2h7.2a2 2 0 0 1 2 2v7.3a2 2 0 0 1-2 2h-13a2 2 0 0 1-2-2zM12 11v5M9.5 13.5h5")
    val edit = icon("M4.5 19.5l1-4L16 5l3 3L8.5 18.5zM14 7l3 3")
    val copy = icon("M9 9h10v11H9zM5 15V4h10")
    val info = icon("M4 12a8 8 0 1 0 16 0a8 8 0 1 0-16 0M12 11v5M12 8v.5")
    val trash = icon("M5 7h14M10 7V4.5h4V7M7 7l1 13h8l1-13")
    val zip = icon("M5 7h14v13H5zM4 4h16v3H4zM10 11h4")
    val history = icon("M5 12a7 7 0 1 0 2-4.9M6.5 3.5v4h4M12 8.5V12l3 2")
}

@Composable
fun Logo() {
    Box(
        Modifier.size(56.dp).clip(RoundedCornerShape(12.dp)).background(Color(0xFF0E0F14)),
        contentAlignment = Alignment.Center,
    ) {
        // The launcher foreground keeps a safe zone around the mark; crop it to the 72 visible units.
        Image(painterResource(R.drawable.ic_launcher_foreground), null, Modifier.requiredSize(84.dp))
    }
}

@Composable
fun Title(text: String, modifier: Modifier = Modifier) =
    Text(text, modifier.semantics { heading() }, style = MaterialTheme.typography.headlineSmall)

@Composable
fun Section(text: String) = Text(
    text,
    Modifier.padding(start = 16.dp, top = 16.dp, end = 16.dp, bottom = 4.dp).semantics { heading() },
    color = MaterialTheme.colorScheme.onSurfaceVariant,
    style = MaterialTheme.typography.labelMedium,
)

/** An empty state: the icon over one centred sentence. */
@Composable
fun Note(text: String, icon: ImageVector) = Column(
    Modifier.fillMaxWidth().padding(horizontal = 24.dp, vertical = 48.dp),
    horizontalAlignment = Alignment.CenterHorizontally,
    verticalArrangement = Arrangement.spacedBy(12.dp),
) {
    Icon(icon, null, Modifier.size(32.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
    Text(text, textAlign = TextAlign.Center, style = MaterialTheme.typography.titleMedium)
}

@Composable
fun MainButton(text: String, onClick: () -> Unit, enabled: Boolean = true) =
    Button(onClick, Modifier.fillMaxWidth().heightIn(min = 48.dp), enabled, shape = RoundedCornerShape(8.dp)) { Text(text) }

@Composable
fun LinkButton(text: String, onClick: () -> Unit, enabled: Boolean = true) =
    TextButton(
        onClick,
        Modifier.heightIn(min = 48.dp),
        enabled,
        shape = RoundedCornerShape(8.dp),
        // As in the mockup: the text's color and underlined, so a link does not rest on color.
        colors = ButtonDefaults.textButtonColors(contentColor = MaterialTheme.colorScheme.onSurface),
        // No side inset, so the text lines up with the fields and headings.
        contentPadding = PaddingValues(vertical = 8.dp),
    ) { Text(text, textDecoration = TextDecoration.Underline) }

/** A centred state that fills its space: icon, sentence, detail and one action. */
@Composable
fun Problem(
    icon: ImageVector,
    title: String,
    detail: String? = null,
    logo: Boolean = false,
    action: (@Composable () -> Unit)? = null,
) = Column(
    Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(24.dp),
    horizontalAlignment = Alignment.CenterHorizontally,
    verticalArrangement = Arrangement.spacedBy(16.dp, Alignment.CenterVertically),
) {
    if (logo) Logo() else Icon(icon, null, Modifier.size(40.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
    Text(
        title,
        Modifier.semantics { liveRegion = LiveRegionMode.Polite },
        textAlign = TextAlign.Center,
        style = MaterialTheme.typography.titleLarge,
    )
    if (detail != null) Text(detail, color = MaterialTheme.colorScheme.onSurfaceVariant, textAlign = TextAlign.Center)
    action?.invoke()
}

/** A destructive or secondary action. */
@Composable
fun OutlineButton(text: String, onClick: () -> Unit, color: Color = MaterialTheme.colorScheme.onSurface) =
    OutlinedButton(
        onClick,
        Modifier.fillMaxWidth().heightIn(min = 48.dp),
        shape = RoundedCornerShape(8.dp),
        border = BorderStroke(1.dp, if (color == MaterialTheme.colorScheme.error) color else MaterialTheme.colorScheme.outline),
        colors = ButtonDefaults.outlinedButtonColors(contentColor = color),
    ) { Text(text) }

/** Asks for a file or folder name; the action waits for a usable one. */
@Composable
fun NameDialog(title: String, initial: String, action: String, onDone: (String) -> Unit, onClose: () -> Unit) {
    var name by rememberSaveable { mutableStateOf(initial) }
    AlertDialog(
        onDismissRequest = onClose,
        shape = RoundedCornerShape(16.dp),
        title = { Text(title) },
        text = {
            TextField(
                name,
                { name = it },
                // A fixed width that fits the narrowest dialog: the field's own minimum does not, and
                // the dialog then never settles on a size.
                Modifier.width(232.dp),
                label = { Text(stringResource(R.string.name_label)) },
                singleLine = true,
            )
        },
        confirmButton = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                MainButton(
                    action,
                    {
                        onDone(name)
                        onClose()
                    },
                    name.isNotBlank() && '/' !in name,
                )
                OutlineButton(stringResource(R.string.cancel), onClose)
            }
        },
    )
}

/** A password typed twice, after the current one when [askOld]. [warning] is what choosing it costs. */
@Composable
fun PasswordDialog(
    title: String,
    warning: String,
    askOld: Boolean,
    onDone: (old: String, new: String, hint: String) -> Unit,
    onClose: () -> Unit,
) {
    // Not saveable: a password is never written to the saved state.
    var old by remember { mutableStateOf("") }
    var new by remember { mutableStateOf("") }
    var again by remember { mutableStateOf("") }
    // Nor the hint: it may hold the password by mistake.
    var hint by remember { mutableStateOf("") }
    val revealing = !hintIsSafe(new, hint) || (askOld && !hintIsSafe(old, hint))
    AlertDialog(
        onDismissRequest = onClose,
        shape = RoundedCornerShape(16.dp),
        title = { Text(title) },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                if (askOld) SecretField(old, R.string.password_current) { old = it }
                SecretField(new, R.string.password_new) { new = it }
                SecretField(again, R.string.password_again) { again = it }
                TextField(
                    hint,
                    { hint = it.take(MAX_HINT) },
                    Modifier.width(232.dp),
                    label = { Text(stringResource(R.string.password_hint_label)) },
                    singleLine = true,
                    isError = revealing,
                )
                if (revealing && new.isNotEmpty()) {
                    Text(stringResource(R.string.password_hint_reveals), color = MaterialTheme.colorScheme.error)
                }
                Text(warning, style = MaterialTheme.typography.bodySmall)
            }
        },
        confirmButton = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                MainButton(
                    stringResource(R.string.save),
                    {
                        onDone(old, new, hint)
                        onClose()
                    },
                    new.length >= 6 && new == again && (!askOld || old.isNotEmpty()) && !revealing,
                )
                OutlineButton(stringResource(R.string.cancel), onClose)
            }
        },
    )
}

private const val MAX_HINT = 100

/** As the Rust side decides it: the hint is kept in the clear, so it may not give the password away. */
internal fun hintIsSafe(password: String, hint: String): Boolean {
    if (hint.length > MAX_HINT) return false
    var word = password.filter(Char::isLetterOrDigit).lowercase()
    var text = hint.filter(Char::isLetterOrDigit).lowercase()
    // A password that is mostly symbols is compared as typed.
    if (word.length < 4) {
        word = password.lowercase()
        text = hint.lowercase()
    }
    if (word.isEmpty()) return true
    return !(word in text || word.reversed() in text || text.length >= 4 && text.length * 2 >= word.length && text in word)
}

@Composable
internal fun SecretField(value: String, label: Int, onChange: (String) -> Unit) =
    TextField(
        value,
        onChange,
        // A fixed width, as in [NameDialog].
        Modifier.width(232.dp),
        label = { Text(stringResource(label)) },
        singleLine = true,
        visualTransformation = PasswordVisualTransformation(),
        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password),
    )

/** Asked before a switch whose cost has to be said first. */
@Composable
fun ConfirmDialog(title: String, text: String, onClose: () -> Unit, onConfirm: () -> Unit) {
    AlertDialog(
        onDismissRequest = onClose,
        title = { Text(title) },
        text = { Text(text) },
        confirmButton = {
            TextButton(
                onClick = {
                    onClose()
                    onConfirm()
                },
            ) { Text(stringResource(R.string.turn_on)) }
        },
        dismissButton = { TextButton(onClick = onClose) { Text(stringResource(R.string.cancel)) } },
    )
}
