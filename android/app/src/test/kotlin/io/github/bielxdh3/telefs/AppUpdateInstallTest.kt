package io.github.bielxdh3.telefs

import android.content.Intent
import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class AppUpdateInstallTest {
    @Test
    fun theApkIsHandedToTheInstallerWithAReadGrant() {
        val app = RuntimeEnvironment.getApplication()
        val apk = File(app.cacheDir, "updates/TeleFS-2.1.0-arm64-v8a.apk")
        apk.parentFile!!.mkdirs()
        apk.writeText("apk")
        installUpdate(app, apk)
        val intent = shadowOf(app).nextStartedActivity
        assertEquals(Intent.ACTION_VIEW, intent?.action)
        assertEquals("application/vnd.android.package-archive", intent?.type)
        assertEquals("content", intent?.data?.scheme)
        assertEquals(Intent.FLAG_GRANT_READ_URI_PERMISSION, intent!!.flags and Intent.FLAG_GRANT_READ_URI_PERMISSION)
    }
}
