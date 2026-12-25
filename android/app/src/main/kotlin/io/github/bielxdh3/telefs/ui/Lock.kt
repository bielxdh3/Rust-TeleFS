package io.github.bielxdh3.telefs.ui

import android.app.Activity
import android.hardware.biometrics.BiometricManager.Authenticators
import android.hardware.biometrics.BiometricPrompt
import android.os.Build
import android.os.CancellationSignal
import android.view.WindowManager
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
 * The system's own prompt: fingerprint or face, else the phone's PIN, pattern or password. The app
 * keeps no secret of its own.
 */
fun Activity.authenticate(title: String, done: (Boolean) -> Unit): () -> Unit {
    val builder = BiometricPrompt.Builder(this).setTitle(title)
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
        builder.setAllowedAuthenticators(Authenticators.BIOMETRIC_WEAK or Authenticators.DEVICE_CREDENTIAL)
    } else {
        // Android 10 has no setAllowedAuthenticators; this is its way to offer the screen lock.
        @Suppress("DEPRECATION")
        builder.setDeviceCredentialAllowed(true)
    }
    val cancel = CancellationSignal()
    builder.build().authenticate(cancel, mainExecutor, object : BiometricPrompt.AuthenticationCallback() {
        override fun onAuthenticationSucceeded(result: BiometricPrompt.AuthenticationResult) = done(true)

        override fun onAuthenticationError(errorCode: Int, errString: CharSequence) = done(false)
    })
    return cancel::cancel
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
