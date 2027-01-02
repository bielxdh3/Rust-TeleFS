package io.github.bielxdh3.telefs.ui

import androidx.compose.material3.ColorScheme
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.MutableState
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.sp
import io.github.bielxdh3.telefs.R

// The colors of the desktop app (crates/ui/src/theme.rs); no Android dynamic color.
// Material's roles: surfaceVariant is surfaceAlt, onSurfaceVariant is muted.
private val Light = lightColorScheme(
    primary = Color(0xFF3454D1), onPrimary = Color.White,
    primaryContainer = Color(0xFFE4E9FB), onPrimaryContainer = Color(0xFF161A22),
    secondaryContainer = Color(0xFFE4E9FB), onSecondaryContainer = Color(0xFF161A22),
    background = Color.White, onBackground = Color(0xFF161A22),
    surface = Color.White, onSurface = Color(0xFF161A22),
    surfaceVariant = Color(0xFFEBEEF4), onSurfaceVariant = Color(0xFF555E6E),
    surfaceContainer = Color(0xFFFFFFFF), surfaceContainerHigh = Color(0xFFFFFFFF),
    surfaceContainerHighest = Color(0xFFEBEEF4),
    outline = Color(0xFF7A8394), outlineVariant = Color(0xFFD5DAE3),
    error = Color(0xFFB83228), onError = Color.White,
)

private val Dark = darkColorScheme(
    primary = Color(0xFF8299F8), onPrimary = Color(0xFF0B0E14),
    primaryContainer = Color(0xFF222A4A), onPrimaryContainer = Color(0xFFE8EBF1),
    secondaryContainer = Color(0xFF222A4A), onSecondaryContainer = Color(0xFFE8EBF1),
    background = Color(0xFF171B22), onBackground = Color(0xFFE8EBF1),
    surface = Color(0xFF171B22), onSurface = Color(0xFFE8EBF1),
    surfaceVariant = Color(0xFF1F242D), onSurfaceVariant = Color(0xFFA0A9B9),
    surfaceContainer = Color(0xFF171B22), surfaceContainerHigh = Color(0xFF1F242D),
    surfaceContainerHighest = Color(0xFF1F242D),
    outline = Color(0xFF7A8394), outlineVariant = Color(0xFF2E3541),
    error = Color(0xFFF27A70), onError = Color(0xFF0B0E14),
)

private fun style(size: Int, line: Int, weight: FontWeight = FontWeight.Normal) =
    TextStyle(fontSize = size.sp, lineHeight = line.sp, fontWeight = weight)

private val Type = Typography(
    displaySmall = style(40, 48, FontWeight.SemiBold).copy(fontFeatureSettings = "tnum"),
    headlineMedium = style(28, 32, FontWeight.SemiBold),
    headlineSmall = style(24, 32, FontWeight.SemiBold),
    titleLarge = style(20, 28, FontWeight.SemiBold),
    titleMedium = style(15, 20, FontWeight.Medium),
    bodyLarge = style(15, 22),
    bodyMedium = style(14, 20),
    bodySmall = style(13, 18),
    labelLarge = style(14, 20, FontWeight.Medium),
    labelMedium = style(12, 16, FontWeight.Medium),
)

/** The accent the person may choose; the first is the desktop's own blue. */
val ACCENTS = listOf(
    "" to R.string.accent_blue,
    "green" to R.string.accent_green,
    "purple" to R.string.accent_purple,
    "orange" to R.string.accent_orange,
)

/** The chosen accent, for Settings to change. */
val LocalAccent = compositionLocalOf<MutableState<String>> { mutableStateOf("") }

private fun ColorScheme.accent(primary: Long, container: Long) = copy(
    primary = Color(primary),
    primaryContainer = Color(container),
    secondaryContainer = Color(container),
)

private fun scheme(dark: Boolean, accent: String): ColorScheme {
    val base = if (dark) Dark else Light
    return when (accent) {
        "green" -> if (dark) base.accent(0xFF6FD29A, 0xFF17382A) else base.accent(0xFF17713F, 0xFFE0F2E8)
        "purple" -> if (dark) base.accent(0xFFB79BF2, 0xFF312450) else base.accent(0xFF7040C0, 0xFFEEE6FA)
        "orange" -> if (dark) base.accent(0xFFF0A35C, 0xFF45301C) else base.accent(0xFF9A4B00, 0xFFFBEADB)
        else -> base
    }
}

@Composable
fun TeleFsTheme(dark: Boolean, accent: String = "", content: @Composable () -> Unit) =
    MaterialTheme(colorScheme = scheme(dark, accent), typography = Type, content = content)

/** The theme of the whole app, which Settings changes the accent of. */
@Composable
fun TeleFsTheme(dark: Boolean, accent: MutableState<String>, content: @Composable () -> Unit) =
    CompositionLocalProvider(LocalAccent provides accent) { TeleFsTheme(dark, accent.value, content) }
