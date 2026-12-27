package io.github.bielxdh3.telefs.upload

import android.content.Context
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import io.github.bielxdh3.telefs.MainActivity

/** What this phone allows on top of [app]: Wi-Fi only, unless mobile data was allowed. */
class PhoneRules(private val context: Context, private val app: UploadPolicy) : UploadPolicy {
    override fun maySend() = app.maySend() && !holds()

    override fun holds() = onMobileData()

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
