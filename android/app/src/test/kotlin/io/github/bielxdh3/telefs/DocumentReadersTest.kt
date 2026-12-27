package io.github.bielxdh3.telefs

import android.os.Handler
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class DocumentReadersTest {
    @Test
    fun aFileWaitingForTheRemoteHoldsNoOtherFileUp() {
        val slow = documentReader()
        val other = documentReader()
        val arrived = CountDownLatch(1)
        val read = CountDownLatch(1)
        try {
            Handler(slow.looper).post { arrived.await() }
            Handler(other.looper).post { read.countDown() }

            assertTrue(read.await(5, TimeUnit.SECONDS))
        } finally {
            arrived.countDown()
            slow.quitSafely()
            other.quitSafely()
        }
    }
}
