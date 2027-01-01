package io.github.bielxdh3.telefs.ui

import androidx.compose.runtime.Composable
import io.github.bielxdh3.telefs.Proxy
import io.github.bielxdh3.telefs.ProxyAccess
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers

/** The switch, the server and the sign-in of the proxy, with a Test button. */
@Composable
fun ProxyScreen(
    access: ProxyAccess,
    save: (Proxy) -> Unit,
    close: () -> Unit,
    io: CoroutineDispatcher = Dispatchers.IO,
) {
}

/** Shown where Telegram does not answer. */
@Composable
fun ProxyHint(enabled: Boolean, internetWorks: Boolean, open: () -> Unit) {
}
