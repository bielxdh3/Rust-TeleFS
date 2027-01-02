package io.github.bielxdh3.telefs

import android.content.Intent
import android.os.Build
import androidx.core.content.FileProvider
import java.io.File
import java.security.MessageDigest
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.util.ReflectionHelpers

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class AppUpdateInstallTest {
    // FileProvider remembers the first test's folders for the whole run, and each test has its own.
    @Before
    @After
    fun forgetProviderRoots() =
        ReflectionHelpers.getStaticField<HashMap<*, *>>(FileProvider::class.java, "sCache").clear()

    @Test
    fun aDownloadThatEndsBehindOtherAppsOpensTheInstallerWhenTheAppIsBack() {
        val app = RuntimeEnvironment.getApplication()
        val apk = "the new app".toByteArray()
        val hash = MessageDigest.getInstance("SHA-256").digest(apk).joinToString("") { "%02x".format(it) }
        val sums = Build.SUPPORTED_ABIS.joinToString("\n") { "$hash  TeleFS-2.1.0-$it.apk" }
        val updater = Updater(app, CoroutineScope(Dispatchers.Unconfined), "2.0.0", Dispatchers.Unconfined) { url, _ ->
            if (url.endsWith(".txt")) sums.toByteArray() else apk
        }
        updater.check()
        updater.shown(false)

        updater.update()

        assertNull(shadowOf(app).nextStartedActivity)
        updater.shown(true)
        assertEquals(Intent.ACTION_VIEW, shadowOf(app).nextStartedActivity?.action)
        updater.shown(false)
        updater.shown(true)
        assertNull(shadowOf(app).nextStartedActivity)
    }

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
