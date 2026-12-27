package io.github.bielxdh3.telefs.upload

import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import android.os.BatteryManager
import io.github.bielxdh3.telefs.MainActivity

/** What this phone allows on top of [app]: Wi-Fi only, unless mobile data was allowed, and a pause at 1%. */
class PhoneRules(private val context: Context, private val app: UploadPolicy) : UploadPolicy {
    override fun maySend() = app.maySend() && !holds()

    override fun holds() = onMobileData() || battery()?.let { it <= 1 } == true

    /** The charge in percent while not charging; null when charging or not known. */
    fun battery(): Int? {
        val state = context.registerReceiver(null, IntentFilter(Intent.ACTION_BATTERY_CHANGED)) ?: return null
        val level = state.getIntExtra(BatteryManager.EXTRA_LEVEL, -1)
        val scale = state.getIntExtra(BatteryManager.EXTRA_SCALE, 0)
        if (level < 0 || scale <= 0 || state.getIntExtra(BatteryManager.EXTRA_PLUGGED, 0) != 0) return null
        return level * 100 / scale
    }

    /** A metered network counts as mobile data. An unknown one is left to the sending itself. */
    private fun onMobileData(): Boolean {
        if (context.getSharedPreferences(MainActivity.PREFS, Context.MODE_PRIVATE)
                .getBoolean(MainActivity.MOBILE_DATA, false)
        ) {
            return false
        }
        val connectivity = context.getSystemService(ConnectivityManager::class.java)
        val network = connectivity.getNetworkCapabilities(connectivity.activeNetwork) ?: return false
        return !network.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_METERED)
    }
}
