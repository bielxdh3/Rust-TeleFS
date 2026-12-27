package io.github.bielxdh3.telefs

import android.content.pm.PackageManager
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config

/** Only the system may ask the provider; other apps get what the person picks for them. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class DocumentsManifestTest {
    @Test
    fun theDriveIsOfferedToTheSystemPickerOnly() {
        val app = RuntimeEnvironment.getApplication()
        val provider = app.packageManager.resolveContentProvider("${app.packageName}.documents", PackageManager.GET_META_DATA)

        assertNotNull(provider)
        assertEquals("android.permission.MANAGE_DOCUMENTS", provider!!.readPermission)
        assertEquals(true, provider.exported && provider.grantUriPermissions)
    }
}
