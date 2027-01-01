package io.github.bielxdh3.telefs

import android.content.SharedPreferences

const val LIMIT_UPLOAD = "limit_upload"
const val LIMIT_DOWNLOAD = "limit_download"

/** Where the number typed for [key] is kept, in MB/s. */
fun rateKey(key: String) = key + "_mb"

/** The bytes per second the choice under [key] allows; 0 is no limit. */
fun speedLimit(prefs: SharedPreferences, key: String): Long {
    if (!prefs.contains(key) && !prefs.contains(rateKey(key))) return 0
    val megabytes = megabytes(prefs.getString(rateKey(key), DEFAULT_RATE).orEmpty()) ?: return 0
    return (megabytes * 1_000_000).toLong()
}

const val DEFAULT_RATE = "1"

/**
 * The number typed, or null when it is not a usable rate. Never under 0.1 MB/s: slower than that,
 * a 32 MiB part among a few others would not end within the hour one upload attempt may take.
 */
fun megabytes(typed: String): Double? = typed.toDoubleOrNull()?.takeIf { it > 0 }

/** Hands both choices to the engine, which takes them at once. */
fun Repository.applySpeedLimits(prefs: SharedPreferences) =
    setSpeedLimits(speedLimit(prefs, LIMIT_UPLOAD), speedLimit(prefs, LIMIT_DOWNLOAD))
