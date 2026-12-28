package io.github.bielxdh3.telefs

import android.content.Context
import java.io.File

data class Update(val version: String, val apk: String, val sha256: String)

fun isGithubUrl(url: String): Boolean = false

fun newerUpdate(sums: String, installed: String, abis: List<String>): Update? = null

fun checkUpdate(installed: String, abis: List<String>, get: (String, Int) -> ByteArray): Update? = null

fun downloadUpdate(update: Update, dir: File, get: (String, Int) -> ByteArray): File = File(dir, "none")

fun installUpdate(context: Context, apk: File) {}
