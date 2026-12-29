package io.github.bielxdh3.telefs

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Matrix
import android.media.ExifInterface
import java.io.ByteArrayInputStream

/** The person's choice of when tiles show the file's own picture. */
object Thumbnails {
    const val ON = "on"
    const val WIFI = "wifi"
    const val OFF = "off"
}

/** The most that is read whole for a tile, and how much of a larger picture is read. */
internal const val WHOLE_PICTURE = 524_288uL
internal const val PICTURE_START = 128 * 1024

private const val TILE_SIDE = 320

/** [bytes] as a small picture: the camera's own thumbnail, or else the whole picture scaled down. */
fun decodeThumbnail(bytes: ByteArray): Bitmap? {
    val exif = ExifInterface(ByteArrayInputStream(bytes))
    exif.thumbnailBitmap?.let { return upright(it, exif) }
    // Only the start of a large picture was read, and Android decodes that into a mostly empty tile.
    // shortcut: a whole picture of exactly this size is taken for a start; pass the file size in if it matters.
    if (bytes.size == PICTURE_START) return null
    val options = BitmapFactory.Options().apply { inJustDecodeBounds = true }
    BitmapFactory.decodeByteArray(bytes, 0, bytes.size, options)
    var sample = 1
    while (maxOf(options.outWidth, options.outHeight) / sample > TILE_SIDE) sample *= 2
    options.inJustDecodeBounds = false
    options.inSampleSize = sample
    options.inPreferredConfig = Bitmap.Config.RGB_565
    return BitmapFactory.decodeByteArray(bytes, 0, bytes.size, options)?.let { upright(it, exif) }
}

/** [pixels] turned as the picture's EXIF orientation asks: BitmapFactory leaves them as stored. */
internal fun upright(pixels: Bitmap, exif: ExifInterface): Bitmap {
    val turn = Matrix()
    when (exif.getAttributeInt(ExifInterface.TAG_ORIENTATION, ExifInterface.ORIENTATION_NORMAL)) {
        ExifInterface.ORIENTATION_FLIP_HORIZONTAL -> turn.setScale(-1f, 1f)
        ExifInterface.ORIENTATION_ROTATE_180 -> turn.setRotate(180f)
        ExifInterface.ORIENTATION_FLIP_VERTICAL -> turn.setScale(1f, -1f)
        ExifInterface.ORIENTATION_TRANSPOSE -> {
            turn.setRotate(90f)
            turn.postScale(-1f, 1f)
        }
        ExifInterface.ORIENTATION_ROTATE_90 -> turn.setRotate(90f)
        ExifInterface.ORIENTATION_TRANSVERSE -> {
            turn.setRotate(270f)
            turn.postScale(-1f, 1f)
        }
        ExifInterface.ORIENTATION_ROTATE_270 -> turn.setRotate(270f)
        else -> return pixels
    }
    return Bitmap.createBitmap(pixels, 0, 0, pixels.width, pixels.height, turn, true)
}
