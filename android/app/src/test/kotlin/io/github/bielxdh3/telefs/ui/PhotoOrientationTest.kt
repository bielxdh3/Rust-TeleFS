package io.github.bielxdh3.telefs.ui

import android.graphics.Bitmap
import io.github.bielxdh3.telefs.decodeThumbnail
import java.io.ByteArrayOutputStream
import java.io.DataOutputStream
import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/** A camera that stores a portrait photo as landscape pixels plus a rotate tag. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class PhotoOrientationTest {
    private fun jpeg(width: Int, height: Int) = ByteArrayOutputStream().also {
        Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888).compress(Bitmap.CompressFormat.JPEG, 90, it)
    }.toByteArray()

    /** [picture] with an EXIF block saying "rotate 90 degrees", and [thumbnail] inside it if given. */
    private fun rotated(picture: ByteArray, thumbnail: ByteArray? = null): ByteArray {
        val tiff = ByteArrayOutputStream()
        DataOutputStream(tiff).apply {
            fun entry(tag: Int, type: Int, value: Int) {
                writeShort(tag)
                writeShort(type)
                writeInt(1)
                if (type == 3) {
                    writeShort(value)
                    writeShort(0)
                } else {
                    writeInt(value)
                }
            }
            writeBytes("MM")
            writeShort(42)
            writeInt(8)
            writeShort(1)
            entry(0x0112, 3, 6)
            writeInt(if (thumbnail == null) 0 else 26)
            if (thumbnail != null) {
                writeShort(2)
                entry(0x0201, 4, 56)
                entry(0x0202, 4, thumbnail.size)
                writeInt(0)
                write(thumbnail)
            }
        }
        val out = ByteArrayOutputStream()
        DataOutputStream(out).apply {
            write(picture, 0, 2)
            writeShort(0xFFE1)
            writeShort(tiff.size() + 8)
            writeBytes("Exif")
            writeShort(0)
            write(tiff.toByteArray())
            write(picture, 2, picture.size - 2)
        }
        return out.toByteArray()
    }

    private fun size(bitmap: Bitmap) = bitmap.width to bitmap.height

    @Test
    fun theOpenedPhotoIsUpright() {
        val file = File(RuntimeEnvironment.getApplication().cacheDir, "portrait.jpg")
        file.writeBytes(rotated(jpeg(32, 16)))
        assertEquals(16 to 32, size(decodePhoto(file)))
    }

    @Test
    fun aTileMadeFromTheWholePictureIsUpright() {
        assertEquals(16 to 32, size(decodeThumbnail(rotated(jpeg(32, 16)))!!))
    }

    @Test
    fun aTileMadeFromTheCamerasThumbnailIsUpright() {
        assertEquals(16 to 32, size(decodeThumbnail(rotated(jpeg(8, 8), jpeg(32, 16)))!!))
    }
}
