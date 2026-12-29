package io.github.bielxdh3.telefs

import android.graphics.Bitmap
import java.io.ByteArrayOutputStream
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class ThumbnailOptionTest {
    private var asked = 0
    private var mode = Thumbnails.ON
    private var metered = false

    private val png = ByteArrayOutputStream().also {
        Bitmap.createBitmap(8, 8, Bitmap.Config.ARGB_8888).compress(Bitmap.CompressFormat.PNG, 100, it)
    }.toByteArray()

    private val repository = object : Repository by FakeRepository() {
        override val demo = false
        override suspend fun thumbnail(id: Int): ByteArray {
            asked++
            return png
        }
    }

    private val model = AppModel(repository, thumbnailMode = { mode }, metered = { metered }).also {
        it.qrScanned()
        it.openDrive(it.state.drives.first().id)
    }

    private fun shown(id: Int) = runBlocking { model.thumbnail(id) != null }

    @Test
    fun thumbnailsFollowTheChoiceOfOnWifiOnlyOrOff() {
        mode = Thumbnails.WIFI
        metered = true
        assertEquals(false, shown(1))
        assertEquals(0, asked)

        metered = false
        assertEquals(true, shown(1))

        // What was already fetched costs no data.
        metered = true
        assertEquals(true, shown(1))

        mode = Thumbnails.OFF
        metered = false
        assertEquals(false, shown(1))
        assertEquals(false, shown(2))
        assertEquals(1, asked)
    }
}
