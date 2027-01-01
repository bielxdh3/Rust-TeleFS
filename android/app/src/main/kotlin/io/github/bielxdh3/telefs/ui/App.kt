package io.github.bielxdh3.telefs.ui

import io.github.bielxdh3.telefs.Duplicate
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.material3.AlertDialog
import androidx.compose.runtime.CompositionLocalProvider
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
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.consumeWindowInsets
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.foundation.layout.size
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.NavigationBar
import androidx.compose.material3.NavigationBarItem
import androidx.compose.material3.NavigationBarItemDefaults
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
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
import io.github.bielxdh3.telefs.Updater
import kotlinx.coroutines.delay

@Composable
fun App(
    model: AppModel,
    state: AppState,
    lock: AppLock = remember { AppLock(false, { false }, { 0 }) {} },
    updater: Updater? = null,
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
    val accent = remember { mutableStateOf(prefs.getString("accent", "").orEmpty()) }
    TeleFsTheme(dark, accent) {
        CompositionLocalProvider(LocalThumbnails provides model::thumbnail) {
        Surface(Modifier.fillMaxSize()) {
            Column {
            if (state.demo) DemoNotice()
            // A development build never has an update, so the two notices do not meet.
            val update = updater?.available?.takeUnless { lock.locked }
            if (update != null) UpdateNotice(update.version, updater.busy, updater::update)
            // The notice has taken the status bar's place, so what is under it does not leave it again.
            val below = if (state.demo || update != null) {
                Modifier.consumeWindowInsets(WindowInsets.safeDrawing.only(WindowInsetsSides.Top))
            } else {
                Modifier
            }
            Box(Modifier.weight(1f).then(below)) {
            // Nothing else is composed while locked, dialogs included. The upload service does not care.
            // The screens' saved state is kept: typed text, list places and a picker still waiting.
            if (lock.locked) Box(Modifier.safeDrawingPadding()) { LockScreen(ask, lock::unlocked) }
            else screens.SaveableStateProvider("screens") { when (state.screen) {
                Screen.Main -> {
                    Main(model, state, theme, lock, ask) {
                        theme = it
                        prefs.edit().putString(MainActivity.THEME, it).apply()
                    }
                    state.duplicates?.let { DuplicateDialog(it, model::answerDuplicates) }
                    UnzipDialog(model.unzip)
                }
                Screen.Drives -> Box(Modifier.safeDrawingPadding()) { DrivesScreen(model, state) }
                else -> Box(Modifier.safeDrawingPadding()) {
                    if (state.connectionFailed) ConnectionError(model) else SignInScreen(model, state)
                }
            } }
            // Over whatever screen: a new key is not lost to leaving the drive while it was made.
            if (!lock.locked) RecoveryKeyDialog(model.recovery)
            if (state.proxyUnsaved && !lock.locked) ProxyUnsaved(model::proxyUnsavedRead)
            }
            }
        }
        }
    }
}

@Composable
private fun DuplicateDialog(names: List<String>, onAnswer: (Duplicate) -> Unit) {
    AlertDialog(
        onDismissRequest = { onAnswer(Duplicate.Skip) },
        shape = RoundedCornerShape(16.dp),
        title = { Text(pluralStringResource(R.plurals.duplicate_title, names.size, names.first(), names.size)) },
        text = { Text(stringResource(R.string.duplicate_text)) },
        confirmButton = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                MainButton(stringResource(R.string.duplicate_keep), { onAnswer(Duplicate.KeepBoth) })
                OutlineButton(stringResource(R.string.duplicate_replace), { onAnswer(Duplicate.Replace) })
                OutlineButton(stringResource(R.string.duplicate_skip), { onAnswer(Duplicate.Skip) })
            }
        },
    )
}

@Composable
private fun UpdateNotice(version: String, busy: Boolean, onUpdate: () -> Unit) {
    Surface(Modifier.fillMaxWidth(), color = MaterialTheme.colorScheme.surfaceVariant) {
        Row(
            Modifier.windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Top + WindowInsetsSides.Horizontal))
                .padding(horizontal = 16.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(stringResource(R.string.new_version, version), Modifier.weight(1f))
            TextButton(onUpdate, enabled = !busy) {
                if (busy) CircularProgressIndicator(Modifier.size(20.dp), strokeWidth = 2.dp)
                else Text(stringResource(R.string.update))
            }
        }
    }
}

/** Flat and always there while the data is invented. */
@Composable
private fun DemoNotice() {
    Surface(Modifier.fillMaxWidth(), color = MaterialTheme.colorScheme.surfaceVariant) {
        Text(
            stringResource(R.string.demo_notice),
            Modifier.windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Top + WindowInsetsSides.Horizontal))
                .padding(horizontal = 16.dp, vertical = 6.dp),
            style = MaterialTheme.typography.bodySmall,
        )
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
            // With the keyboard open the space goes to what is being typed about.
            if (!keyboardOpen()) Column {
                ZipBar(model, state)
                EndedJobsBar(model, state)
                HorizontalDivider()
                NavigationBar {
                    for (tab in Tab.entries) {
                        val (label, icon) = when (tab) {
                            Tab.Home -> R.string.tab_home to
                                if (state.tab == tab) Icons.homeBold else Icons.home
                            Tab.Files -> R.string.tab_files to
                                if (state.tab == tab) Icons.folderBold else Icons.folder
                            Tab.Gallery -> R.string.tab_gallery to
                                if (state.tab == tab) Icons.galleryBold else Icons.gallery
                            Tab.Uploads -> R.string.tab_uploads to
                                if (state.tab == tab) Icons.uploadBold else Icons.upload
                            Tab.Settings -> R.string.tab_settings to
                                if (state.tab == tab) Icons.slidersBold else Icons.sliders
                        }
                        NavigationBarItem(
                            selected = state.tab == tab,
                            onClick = { model.select(tab) },
                            // A heavier icon and bold text, so the selection does not rest on colour alone.
                            icon = { Icon(icon, null) },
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
        Column(Modifier.padding(padding).fillMaxSize()) {
        NewerDriveBanner(state.newerDrive)
        Box(Modifier.weight(1f).fillMaxWidth()) {
            if (state.viewer != null) ViewerScreen(model, state.viewer, state, state.handOutNote)
            else if (state.trash != null) TrashScreen(model, state)
            else if (state.archive != null) {
                if (state.file != null) FileScreen(model, state) else ArchivedScreen(model, state)
            }
            else when (state.tab) {
                Tab.Home -> HomeScreen(model, state)
                Tab.Files -> if (state.file != null) FileScreen(model, state) else FilesScreen(model, state, lists)
                Tab.Gallery -> lists.SaveableStateProvider("gallery") { GalleryScreen(model, state) }
                Tab.Uploads -> UploadsScreen(model, state)
                Tab.Settings -> SettingsScreen(model, state, theme, onTheme, lock, ask)
            }
            if (state.archiveTaken) ArchiveTakenDialog(model)
        }
        }
    }
}

@Composable
fun keyboardOpen() = WindowInsets.ime.getBottom(LocalDensity.current) > 0
