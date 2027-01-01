package io.github.bielxdh3.telefs

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.provider.Settings
import androidx.lifecycle.ViewModelProvider
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class BatteryExemptionTest {
    @Test
    fun theFirstUploadAsksOnceToBeExemptFromBatterySaving() {
        shadowOf(RuntimeEnvironment.getApplication()).grantPermissions(Manifest.permission.POST_NOTIFICATIONS)
        val activity = Robolectric.buildActivity(MainActivity::class.java).setup().get()
        val model = ViewModelProvider(activity)[AppViewModel::class.java].model
        fun asked() = generateSequence { shadowOf(activity).nextStartedActivity }
            .count { it.action == Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS }

        model.onUploadAction(true)
        assertEquals(1, asked())

        // Whatever was answered, it is not asked again.
        model.onUploadAction(true)
        assertEquals(0, asked())
    }

    @Test
    fun theAnswerToAZipJobsQuestionDoesNotSpendTheBatteryQuestion() {
        val activity = Robolectric.buildActivity(MainActivity::class.java).setup().get()
        val model = ViewModelProvider(activity)[AppViewModel::class.java].model

        model.onZipJob()
        val asked = shadowOf(activity).lastRequestedPermission
        activity.onRequestPermissionsResult(
            asked.requestCode,
            asked.requestedPermissions,
            intArrayOf(PackageManager.PERMISSION_GRANTED),
        )

        val battery = generateSequence { shadowOf(activity).nextStartedActivity }
            .count { it.action == Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS }
        assertEquals(0, battery)
    }
}
