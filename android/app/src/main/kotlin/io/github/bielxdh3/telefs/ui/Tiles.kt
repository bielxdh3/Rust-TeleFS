package io.github.bielxdh3.telefs.ui

import android.content.Context
import android.graphics.Bitmap
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.calculateZoom
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import io.github.bielxdh3.telefs.MainActivity

/** Where a file's picture comes from. */
val LocalThumbnails = staticCompositionLocalOf<suspend (Int) -> Bitmap?> { { null } }

@Composable
fun thumbnail(id: Int, wanted: Boolean): ImageBitmap? {
    val load = LocalThumbnails.current
    return produceState<ImageBitmap?>(null, id, wanted) { value = if (wanted) load(id)?.asImageBitmap() else null }.value
}

/** Tiles across: small, medium, large. */
val TILE_SIZES = listOf(4, 3, 2)

/** The size the person chose, shared by every grid and kept. */
class TileSize(private val context: Context) {
    private val prefs = context.getSharedPreferences(MainActivity.PREFS, Context.MODE_PRIVATE)
    var index by mutableStateOf(prefs.getInt("tile", 1).coerceIn(TILE_SIZES.indices))
        private set

    val columns get() = TILE_SIZES[index]

    fun set(to: Int) {
        index = to.coerceIn(TILE_SIZES.indices)
        prefs.edit().putInt("tile", index).apply()
    }
}

@Composable
fun rememberTileSize(): TileSize {
    val context = LocalContext.current
    return remember { TileSize(context) }
}

/** Two fingers apart make the tiles larger, together smaller. One finger still scrolls. */
@Composable
fun Modifier.pinchTiles(size: TileSize): Modifier {
    val current by rememberUpdatedState(size)
    return pointerInput(Unit) {
        awaitEachGesture {
            var zoom = 1f
            do {
                val event = awaitPointerEvent(PointerEventPass.Initial)
                if (event.changes.count { it.pressed } >= 2) {
                    zoom *= event.calculateZoom()
                    event.changes.forEach { it.consume() }
                    val step = if (zoom > 1.3f) 1 else if (zoom < 0.77f) -1 else 0
                    if (step != 0) {
                        current.set(current.index + step)
                        zoom = 1f
                    }
                }
            } while (event.changes.any { it.pressed })
        }
    }
}
