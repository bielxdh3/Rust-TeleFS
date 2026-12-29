package io.github.bielxdh3.telefs

import android.content.ComponentName
import android.content.Intent
import android.content.IntentFilter
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class DefaultAppTest {
    private val app = RuntimeEnvironment.getApplication()

    @Test
    fun onlyAnInstalledViewerCountsAsTheDefaultApp() {
        assertFalse(hasDefaultApp(app, "a.pdf"))
        val viewer = ComponentName("reader.app", "reader.app.View")
        val packages = shadowOf(app.packageManager)
        packages.addActivityIfNotPresent(viewer)
        packages.addIntentFilterForActivity(
            viewer,
            IntentFilter(Intent.ACTION_VIEW).apply {
                addCategory(Intent.CATEGORY_DEFAULT)
                addDataScheme("content")
                addDataType("application/pdf")
            },
        )

        assertTrue(hasDefaultApp(app, "a.pdf"))
        assertFalse(hasDefaultApp(app, "a.zip"))
    }
}
