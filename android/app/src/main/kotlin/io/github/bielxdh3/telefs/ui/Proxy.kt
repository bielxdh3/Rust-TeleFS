package io.github.bielxdh3.telefs.ui

import android.content.Context
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.wrapContentHeight
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.Proxy
import io.github.bielxdh3.telefs.ProxyAccess
import io.github.bielxdh3.telefs.ProxyCheck
import io.github.bielxdh3.telefs.R
import io.github.bielxdh3.telefs.isTelegramProxyLink
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/** The switch, the server and the sign-in of the proxy, with a Test button. */
@Composable
fun ProxyScreen(
    access: ProxyAccess,
    save: (Proxy) -> Unit,
    close: () -> Unit,
    io: CoroutineDispatcher = Dispatchers.IO,
) {
    val stored by produceState<Proxy?>(null, access) {
        value = withContext(io) { runCatching { access.load() }.getOrDefault(Proxy()) }
    }
    stored?.let { Form(it, access, save, close, io) }
}

@Composable
private fun Form(
    stored: Proxy,
    access: ProxyAccess,
    save: (Proxy) -> Unit,
    close: () -> Unit,
    io: CoroutineDispatcher,
) {
    var on by remember { mutableStateOf(stored.enabled) }
    var host by remember { mutableStateOf(stored.host) }
    var port by remember { mutableStateOf(if (stored.port == 0) "" else stored.port.toString()) }
    // Not saveable: the sign-in stays out of the saved instance state.
    var user by remember { mutableStateOf(stored.user) }
    var password by remember { mutableStateOf(stored.password) }
    var kept by remember { mutableStateOf(stored) }
    var found by remember { mutableStateOf<ProxyCheck?>(null) }
    var testing by remember { mutableStateOf(false) }
    val scope = rememberCoroutineScope()

    fun typed() = Proxy(on, host.trim(), port.toIntOrNull()?.takeIf { it in 1..65535 } ?: 0, user, password)
    fun usable(proxy: Proxy) = proxy.host.isNotEmpty() && proxy.port != 0 && !isTelegramProxyLink(proxy.host)
    fun keep() {
        var now = typed()
        // Switching off counts whatever the fields hold.
        if (!now.enabled && isTelegramProxyLink(now.host)) now = kept.copy(enabled = false)
        // A proxy that is on is never replaced by one that cannot work.
        if (now == kept || isTelegramProxyLink(now.host) || (now.enabled && !usable(now))) return
        kept = now
        save(now)
    }
    fun edit(change: () -> Unit) {
        change()
        found = null
    }
    // Leaving the screen ends the editing.
    DisposableEffect(Unit) { onDispose { keep() } }

    val ready = usable(typed())
    Column(
        Modifier.fillMaxSize().imePadding().verticalScroll(rememberScrollState()).padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Title(stringResource(R.string.proxy))
        Row(
            Modifier.fillMaxWidth()
                .toggleable(on, enabled = on || ready, role = Role.Switch) {
                    edit { on = it }
                    keep()
                }
                .heightIn(min = 56.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Text(stringResource(R.string.proxy_use), Modifier.weight(1f))
            Switch(on, null, enabled = on || ready)
        }
        ProxyField(host, { edit { host = it } }, R.string.proxy_host, KeyboardType.Uri)
        if (isTelegramProxyLink(host)) {
            Text(
                stringResource(R.string.proxy_link),
                Modifier.semantics { liveRegion = LiveRegionMode.Polite },
                color = MaterialTheme.colorScheme.error,
            )
        }
        ProxyField(port, { new -> edit { port = new.filter { it in '0'..'9' }.take(5) } }, R.string.proxy_port, KeyboardType.Number)
        ProxyField(user, { edit { user = it } }, R.string.proxy_user, KeyboardType.Text)
        ProxyField(password, { edit { password = it } }, R.string.proxy_password, KeyboardType.Password, PasswordVisualTransformation())
        MainButton(
            stringResource(if (testing) R.string.proxy_testing else R.string.proxy_test),
            {
                val tried = typed()
                testing = true
                found = null
                scope.launch {
                    val answer = runCatching { withContext(io) { access.check(tried) } }.getOrDefault(ProxyCheck.NoAnswer)
                    // The fields may have changed meanwhile: this answer is only about what was tried.
                    if (typed().copy(enabled = tried.enabled) == tried) found = answer
                    testing = false
                }
            },
            enabled = ready && !testing,
        )
        found?.let {
            Text(
                stringResource(message(it)),
                Modifier.semantics { liveRegion = LiveRegionMode.Polite },
                color = if (it == ProxyCheck.Works) MaterialTheme.colorScheme.onSurface else MaterialTheme.colorScheme.error,
            )
        }
        OutlineButton(stringResource(R.string.proxy_done), close)
    }
}

@Composable
private fun ProxyField(
    value: String,
    onValue: (String) -> Unit,
    label: Int,
    keyboard: KeyboardType,
    transformation: VisualTransformation = VisualTransformation.None,
) = OutlinedTextField(
    value,
    onValue,
    Modifier.fillMaxWidth(),
    label = { Text(stringResource(label)) },
    keyboardOptions = KeyboardOptions(keyboardType = keyboard, autoCorrectEnabled = false),
    visualTransformation = transformation,
    singleLine = true,
)

private fun message(found: ProxyCheck) = when (found) {
    ProxyCheck.Works -> R.string.proxy_works
    ProxyCheck.Login -> R.string.proxy_login
    ProxyCheck.Unreachable -> R.string.proxy_unreachable
    ProxyCheck.Refused -> R.string.proxy_refused
    ProxyCheck.NoAnswer -> R.string.proxy_no_answer
    ProxyCheck.NoLoopback -> R.string.proxy_no_loopback
}

/** Said wherever the person is by then: leaving the proxy screen saves too. */
@Composable
fun ProxyUnsaved(close: () -> Unit) {
    AlertDialog(
        onDismissRequest = close,
        shape = RoundedCornerShape(16.dp),
        text = { Text(stringResource(R.string.proxy_unsaved)) },
        confirmButton = { TextButton(close) { Text(stringResource(android.R.string.ok)) } },
    )
}

/** Shown where Telegram does not answer. */
@Composable
fun ProxyHint(enabled: Boolean, internetWorks: Boolean, open: () -> Unit) {
    if (internetWorks && !enabled) {
        Text(
            stringResource(R.string.proxy_hint),
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            textAlign = TextAlign.Center,
        )
    }
    if (internetWorks || enabled) OutlineButton(stringResource(R.string.proxy), open)
}

@Composable
private fun ProxyDialog(model: AppModel, close: () -> Unit) {
    Dialog(close, DialogProperties(usePlatformDefaultWidth = false)) {
        Surface(Modifier.fillMaxSize()) { ProxyScreen(model.proxies, model::saveProxy, close) }
    }
}

/** Whether Android has checked that the network in use reaches the internet. */
private fun internetWorks(context: Context): Boolean {
    val connectivity = context.getSystemService(ConnectivityManager::class.java)
    val network = connectivity.activeNetwork ?: return false
    return connectivity.getNetworkCapabilities(network)
        ?.hasCapability(NetworkCapabilities.NET_CAPABILITY_VALIDATED) == true
}

/** [ProxyHint] for the screens that say Telegram does not answer. */
@Composable
fun ProxyAdvice(model: AppModel) {
    val context = LocalContext.current
    val works = remember { internetWorks(context) }
    var open by rememberSaveable { mutableStateOf(false) }
    // Read again after the proxy screen closes.
    val enabled by produceState(false, open) {
        value = withContext(Dispatchers.IO) { runCatching { model.proxies.load().enabled }.getOrDefault(false) }
    }
    ProxyHint(enabled, works) { open = true }
    if (open) ProxyDialog(model) { open = false }
}

/** The settings' way to the proxy screen. */
@Composable
fun ProxyRow(model: AppModel) {
    var open by rememberSaveable { mutableStateOf(false) }
    Text(
        stringResource(R.string.proxy),
        Modifier.fillMaxWidth().clickable(role = Role.Button) { open = true }
            .heightIn(min = 56.dp).wrapContentHeight().padding(horizontal = 16.dp),
    )
    if (open) ProxyDialog(model) { open = false }
}
