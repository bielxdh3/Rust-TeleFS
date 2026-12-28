package io.github.bielxdh3.telefs.ui

import android.graphics.Bitmap
import io.github.bielxdh3.telefs.PICTURE_START
import io.github.bielxdh3.telefs.decodeThumbnail
import java.io.ByteArrayOutputStream
import java.util.Random
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class PartialThumbnailTest {
    @Test
    fun theStartOfALargePictureWithoutAThumbnailShowsNoHalfEmptyTile() {
        val random = Random(1)
        val noise = IntArray(600 * 600) { random.nextInt() or (0xFF shl 24) }
        val picture = ByteArrayOutputStream().also {
            Bitmap.createBitmap(noise, 600, 600, Bitmap.Config.ARGB_8888).compress(Bitmap.CompressFormat.JPEG, 100, it)
        }.toByteArray()
        assertTrue(picture.size > PICTURE_START)

        assertNotNull(decodeThumbnail(picture))
        assertNull(decodeThumbnail(picture.copyOf(PICTURE_START)))
    }
}
