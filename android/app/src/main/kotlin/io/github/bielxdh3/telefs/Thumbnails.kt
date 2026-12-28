package io.github.bielxdh3.telefs

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.media.ExifInterface
import java.io.ByteArrayInputStream

/** The most that is read whole for a tile, and how much of a larger picture is read. */
internal const val WHOLE_PICTURE = 512uL * 1024uL
internal const val PICTURE_START = 128 * 1024

private const val TILE_SIDE = 320

/** [bytes] as a small picture: the camera's own thumbnail, or else the whole picture scaled down. */
fun decodeThumbnail(bytes: ByteArray): Bitmap? {
    ExifInterface(ByteArrayInputStream(bytes)).thumbnailBitmap?.let { return it }
    val options = BitmapFactory.Options().apply { inJustDecodeBounds = true }
    BitmapFactory.decodeByteArray(bytes, 0, bytes.size, options)
    var sample = 1
    while (maxOf(options.outWidth, options.outHeight) / sample > TILE_SIDE) sample *= 2
    options.inJustDecodeBounds = false
    options.inSampleSize = sample
    options.inPreferredConfig = Bitmap.Config.RGB_565
    return BitmapFactory.decodeByteArray(bytes, 0, bytes.size, options)
}
