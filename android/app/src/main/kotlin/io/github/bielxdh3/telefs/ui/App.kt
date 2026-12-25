package io.github.bielxdh3.telefs.ui

import android.content.Context
import android.graphics.Color
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.BackHandler
import androidx.activity.compose.LocalActivity
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.NavigationBar
import androidx.compose.material3.NavigationBarItem
import androidx.compose.material3.NavigationBarItemDefaults
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import io.github.bielxdh3.telefs.AppLock
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.AppState
import io.github.bielxdh3.telefs.MainActivity
import io.github.bielxdh3.telefs.R
import io.github.bielxdh3.telefs.Screen
import io.github.bielxdh3.telefs.Tab
import kotlinx.coroutines.delay

@Composable
fun App(
    model: AppModel,
    state: AppState,
    lock: AppLock = remember { AppLock(false, { false }, { 0 }) {} },
    ask: Ask = { _, _ -> {} },
) {
    val activity = LocalActivity.current as ComponentActivity
    val prefs = remember { activity.getSharedPreferences(MainActivity.PREFS, Context.MODE_PRIVATE) }
    // "light", "dark" or empty, which follows the phone.
    var theme by remember { mutableStateOf(prefs.getString(MainActivity.THEME, "").orEmpty()) }
    val dark = if (theme.isEmpty()) isSystemInDarkTheme() else theme == "dark"

    LaunchedEffect(dark) {
        val bars = SystemBarStyle.auto(Color.TRANSPARENT, Color.TRANSPARENT) { dark }
        activity.enableEdgeToEdge(bars, bars)
    }
    LaunchedEffect(lock.enabled) { activity.hideFromRecents(lock.enabled) }
    LaunchedEffect(Unit) {
        while (true) {
            delay(1000)
            model.tick()
        }
    }
    BackHandler(!lock.locked && model.canGoBack) { model.back() }

    val screens = rememberSaveableStateHolder()
    TeleFsTheme(dark) {
        Surface(Modifier.fillMaxSize()) {
            // Nothing else is composed while locked, dialogs included. The upload service does not care.
            // The screens' saved state is kept: typed text, list places and a picker still waiting.
            if (lock.locked) Box(Modifier.safeDrawingPadding()) { LockScreen(ask, lock::unlocked) }
            else screens.SaveableStateProvider("screens") { when (state.screen) {
                Screen.Main -> Main(model, state, theme, lock, ask) {
                    theme = it
                    prefs.edit().putString(MainActivity.THEME, it).apply()
                }
                Screen.Drives -> Box(Modifier.safeDrawingPadding()) { DrivesScreen(model, state) }
                else -> Box(Modifier.safeDrawingPadding()) {
                    if (state.connectionFailed) ConnectionError(model) else SignInScreen(model, state)
                }
            } }
        }
    }
}

@Composable
private fun Main(
    model: AppModel,
    state: AppState,
    theme: String,
    lock: AppLock,
    ask: Ask,
    onTheme: (String) -> Unit,
) {
    // Above the tabs and the file screen, so that the lists keep their place while out of sight.
    val lists = rememberSaveableStateHolder()
    Scaffold(
        modifier = Modifier.imePadding(),
        bottomBar = {
            // Flat, as in the mockup: a rule on top and no pill behind the selected tab.
            val colors = NavigationBarItemDefaults.colors(
                selectedIconColor = MaterialTheme.colorScheme.onSurface,
                selectedTextColor = MaterialTheme.colorScheme.onSurface,
                indicatorColor = androidx.compose.ui.graphics.Color.Transparent,
                unselectedIconColor = MaterialTheme.colorScheme.onSurfaceVariant,
                unselectedTextColor = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            val bar = MaterialTheme.colorScheme.onSurface
            // With the keyboard open the space goes to what is being typed about.
            if (!keyboardOpen()) Column {
                HorizontalDivider()
                NavigationBar {
                    for (tab in Tab.entries) {
                        val (label, icon) = when (tab) {
                            Tab.Files -> R.string.tab_files to Icons.folder
                            Tab.Uploads -> R.string.tab_uploads to Icons.upload
                            Tab.Settings -> R.string.tab_settings to Icons.sliders
                        }
                        NavigationBarItem(
                            selected = state.tab == tab,
                            onClick = { model.select(tab) },
                            // A bar and bold text, so the selected tab does not rest on colour alone.
                            icon = { Icon(icon, null, if (state.tab == tab) Modifier.drawBehind {
                                drawRect(bar, Offset(0f, -4.dp.toPx()), Size(size.width, 3.dp.toPx()))
                            } else Modifier) },
                            label = {
                                Text(stringResource(label), fontWeight = if (state.tab == tab) FontWeight.Bold else null)
                            },
                            colors = colors,
                        )
                    }
                }
            }
        },
    ) { padding ->
        Box(Modifier.padding(padding).fillMaxSize()) {
            when (state.tab) {
                Tab.Files -> if (state.file != null) FileScreen(model, state) else FilesScreen(model, state, lists)
                Tab.Uploads -> UploadsScreen(model, state)
                Tab.Settings -> SettingsScreen(model, state, theme, onTheme, lock, ask)
            }
        }
    }
}

@Composable
fun keyboardOpen() = WindowInsets.ime.getBottom(LocalDensity.current) > 0
