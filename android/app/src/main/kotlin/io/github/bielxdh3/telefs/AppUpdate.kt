package io.github.bielxdh3.telefs

import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.os.Build
import android.widget.Toast
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.core.content.FileProvider
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.IOException
import java.net.URI
import java.net.URL
import java.security.MessageDigest
import javax.net.ssl.HttpsURLConnection
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

private const val RELEASES = "https://github.com/bielxdh3/Rust-TeleFS/releases"

/** Its own name: the computer's release has a SHA256SUMS.txt in the same place. */
private const val SUMS = "SHA256SUMS-android.txt"
private const val MAX_SUMS = 64 * 1024
private const val MAX_APK = 64 * 1024 * 1024
private const val MAX_REDIRECTS = 5

private val HOSTS = setOf(
    "github.com",
    "release-assets.githubusercontent.com",
    "objects.githubusercontent.com",
    "github-releases.githubusercontent.com",
)

data class Update(val version: String, val apk: String, val sha256: String)

fun isGithubUrl(url: String): Boolean {
    val uri = runCatching { URI(url) }.getOrNull() ?: return false
    // The whole authority, so that neither a user nor a port passes.
    return uri.scheme == "https" && uri.rawAuthority?.lowercase() in HOSTS
}

/** X.Y.Z as one number, as android/release-version.sh makes the versionCode; null if not a release. */
private fun versionNumber(name: String): Long? =
    Regex("""(\d{1,4})\.(\d{1,3})\.(\d{1,3})""").matchEntire(name)?.destructured?.let { (major, minor, patch) ->
        major.toLong() * 1_000_000 + minor.toLong() * 1_000 + patch.toLong()
    }

/** The APK for this phone that [sums] lists, if it is newer than [installed]. [abis] best first. */
fun newerUpdate(sums: String, installed: String, abis: List<String>): Update? {
    val current = versionNumber(installed) ?: return null
    val line = Regex("""([0-9a-f]{64})  (TeleFS-(\d+\.\d+\.\d+)-([\w-]+)\.apk)""")
    val listed = sums.lines().mapNotNull { line.matchEntire(it.trim())?.groupValues }
    val (_, sha256, apk, version) = abis.firstNotNullOfOrNull { abi -> listed.find { it[4] == abi } } ?: return null
    return Update(version, apk, sha256).takeIf { (versionNumber(version) ?: 0) > current }
}

/** Null when there is nothing newer, or no way to know. A development build does not ask. */
fun checkUpdate(installed: String, abis: List<String>, get: (String, Int) -> ByteArray): Update? {
    if (versionNumber(installed) == null) return null
    return try {
        newerUpdate(get("$RELEASES/latest/download/$SUMS", MAX_SUMS).decodeToString(), installed, abis)
    } catch (_: IOException) {
        null
    }
}

/** The APK of [update] in [dir], which keeps nothing else. */
fun downloadUpdate(update: Update, dir: File, get: (String, Int) -> ByteArray): File {
    dir.deleteRecursively()
    // shortcut: held in memory, the APKs are under 30 MB (check-apks.sh). Stream if they grow.
    val bytes = get("$RELEASES/download/v${update.version}/${update.apk}", MAX_APK)
    val hash = MessageDigest.getInstance("SHA-256").digest(bytes).joinToString("") { "%02x".format(it) }
    if (hash != update.sha256) throw IOException("The download does not match its SHA-256")
    if (!dir.mkdirs()) throw IOException("No folder for the download")
    return File(dir, update.apk).apply { writeBytes(bytes) }
}

/** GET over HTTPS, following redirects only within GitHub. */
fun fetchHttps(url: String, max: Int): ByteArray {
    var next = url
    repeat(MAX_REDIRECTS + 1) {
        if (!isGithubUrl(next)) throw IOException("Not a GitHub address")
        val connection = URL(next).openConnection() as HttpsURLConnection
        try {
            connection.instanceFollowRedirects = false
            connection.connectTimeout = 15_000
            connection.readTimeout = 30_000
            connection.setRequestProperty("User-Agent", "TeleFS")
            val status = connection.responseCode
            if (status == HttpsURLConnection.HTTP_OK) {
                val body = ByteArrayOutputStream()
                connection.inputStream.use { input ->
                    val buffer = ByteArray(64 * 1024)
                    while (true) {
                        val read = input.read(buffer)
                        if (read < 0) break
                        if (body.size() + read > max) throw IOException("The answer is too large")
                        body.write(buffer, 0, read)
                    }
                }
                return body.toByteArray()
            }
            if (status !in 300..399) throw IOException("GitHub answered $status")
            next = connection.getHeaderField("Location") ?: throw IOException("A redirect to nowhere")
        } finally {
            connection.disconnect()
        }
    }
    throw IOException("Too many redirects")
}

/** Hands [apk] to Android, which asks the owner and checks that it is signed as this app is. */
fun installUpdate(context: Context, apk: File) {
    val uri = FileProvider.getUriForFile(context, "${context.packageName}.share", apk)
    context.startActivity(
        Intent(Intent.ACTION_VIEW)
            .setDataAndType(uri, "application/vnd.android.package-archive")
            .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK),
    )
}

/** What the screen shows of an update. Nothing is downloaded until [update] is tapped. */
class Updater(
    private val context: Context,
    private val scope: CoroutineScope,
    private val installed: String = context.packageManager.getPackageInfo(context.packageName, 0).versionName.orEmpty(),
    private val io: CoroutineDispatcher = Dispatchers.IO,
    private val get: (String, Int) -> ByteArray = ::fetchHttps,
) {
    var available by mutableStateOf<Update?>(null)
        private set
    var busy by mutableStateOf(false)
        private set

    fun check() {
        scope.launch {
            available = withContext(io) {
                checkUpdate(installed, Build.SUPPORTED_ABIS.toList(), get)
            }
        }
    }

    /** A checked APK waiting for the app to be in front: Android drops an installer opened from behind. */
    private var ready: File? = null
    private var shown = false

    /** Whether the app's screens are in front. */
    fun shown(on: Boolean) {
        shown = on
        if (on) install()
    }

    private fun install() {
        val apk = ready ?: return
        ready = null
        try {
            installUpdate(context, apk)
        } catch (_: ActivityNotFoundException) {
            failed()
        }
    }

    fun update() {
        val wanted = available ?: return
        if (busy) return
        busy = true
        scope.launch {
            try {
                val dir = File(context.cacheDir, "updates")
                ready = withContext(io) { downloadUpdate(wanted, dir, get) }
                if (shown) install()
            } catch (_: IOException) {
                failed()
            } finally {
                busy = false
            }
        }
    }

    private fun failed() {
        Toast.makeText(MainActivity.localized(context), R.string.update_failed, Toast.LENGTH_LONG).show()
    }
}
