package io.github.bielxdh3.telefs.ui

import android.app.Activity
import android.content.Context
import android.hardware.biometrics.BiometricManager.Authenticators
import android.hardware.biometrics.BiometricPrompt
import android.os.Build
import android.os.CancellationSignal
import android.view.WindowManager
import android.widget.Toast
import androidx.annotation.RequiresApi
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.res.stringResource
import io.github.bielxdh3.telefs.R

/** Shows the system's prompt under a title and answers whether the owner proved who they are. Returns how to close it. */
typealias Ask = (title: String, done: (Boolean) -> Unit) -> (() -> Unit)

/**
 * The system's own prompt on Android 11 and later: fingerprint or face, else the phone's PIN, pattern
 * or password. The app keeps no secret of its own. Older versions are asked by the activity.
 */
@RequiresApi(Build.VERSION_CODES.R)
fun Activity.authenticate(title: String, done: (Boolean) -> Unit): () -> Unit {
    val prompt = BiometricPrompt.Builder(this)
        .setTitle(title)
        .setAllowedAuthenticators(Authenticators.BIOMETRIC_WEAK or Authenticators.DEVICE_CREDENTIAL)
        .build()
    val cancel = CancellationSignal()
    prompt.authenticate(cancel, mainExecutor, object : BiometricPrompt.AuthenticationCallback() {
        override fun onAuthenticationSucceeded(result: BiometricPrompt.AuthenticationResult) = done(true)

        override fun onAuthenticationError(errorCode: Int, errString: CharSequence) {
            showPromptError(errorCode, errString)
            done(false)
        }
    })
    return cancel::cancel
}

/** Says why the prompt gave up, in the system's words, unless it was simply closed. */
fun Context.showPromptError(errorCode: Int, message: CharSequence) {
    if (errorCode == BiometricPrompt.BIOMETRIC_ERROR_USER_CANCELED ||
        errorCode == BiometricPrompt.BIOMETRIC_ERROR_CANCELED
    ) return
    Toast.makeText(this, message, Toast.LENGTH_LONG).show()
}

/**
 * Keeps the app's content out of the recent apps picture. Before Android 13 only a secure window
 * does that, which also blocks screenshots.
 */
fun Activity.hideFromRecents(hide: Boolean) {
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
        setRecentsScreenshotEnabled(!hide)
    } else if (hide) {
        window.addFlags(WindowManager.LayoutParams.FLAG_SECURE)
    } else {
        window.clearFlags(WindowManager.LayoutParams.FLAG_SECURE)
    }
}

/** All there is to see while the app is locked. It asks at once, and again on the button. */
@Composable
fun LockScreen(ask: Ask, onUnlocked: () -> Unit) {
    val title = stringResource(R.string.unlock_title, "TeleFS")
    var attempt by remember { mutableStateOf(0) }
    DisposableEffect(attempt) {
        val close = ask(title) { if (it) onUnlocked() }
        onDispose { close() }
    }
    Problem(Icons.lock, stringResource(R.string.locked_title)) {
        MainButton(stringResource(R.string.unlock), { attempt++ })
    }
}
