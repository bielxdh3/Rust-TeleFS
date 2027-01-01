package io.github.bielxdh3.telefs.ui

import android.widget.VideoView
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.IconButtonDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Slider
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.AppState
import io.github.bielxdh3.telefs.Playback
import io.github.bielxdh3.telefs.R
import io.github.bielxdh3.telefs.Repeat
import io.github.bielxdh3.telefs.Sleep
import java.io.File
import kotlinx.coroutines.delay

/** The platform's player, for video and audio alike: a song just has nothing to show. */
@Composable
fun Player(model: AppModel, file: File, state: AppState) {
    val playback = state.playback ?: return
    LaunchedEffect(Unit) { model.setSleep(Sleep.Off) }
    var view by remember { mutableStateOf<VideoView?>(null) }
    var failed by remember(file) { mutableStateOf(false) }
    // Saved: turning the phone recreates the screen.
    var position by rememberSaveable(file.path) { mutableStateOf(0) }
    var length by remember(file) { mutableStateOf(0) }
    val playing = playback.playing
    val shown = !playback.pending && !failed
    LaunchedEffect(view, playing) {
        if (!playing) {
            view?.pause()
        } else {
            view?.start()
            while (true) {
                // Still preparing, it has no place yet: the saved one is not written over.
                view?.takeIf { it.duration > 0 }?.let { position = it.currentPosition }
                delay(500)
            }
        }
    }
    // leaving the app releases the video surface; the file reopens stopped, at the start
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    DisposableEffect(lifecycle, file) {
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_STOP) {
                // a player still preparing has no duration and no place worth keeping
                view?.takeIf { it.duration > 0 }?.let { position = it.currentPosition }
                view?.pause()
                model.setPlaying(false)
            }
        }
        lifecycle.addObserver(observer)
        onDispose { lifecycle.removeObserver(observer) }
    }
    Column(Modifier.fillMaxSize()) {
        Box(Modifier.weight(1f).fillMaxWidth().background(Color.Black), contentAlignment = Alignment.Center) {
            // The next file takes a player of its own, and the last one is let go while it loads.
            if (!playback.pending) key(file) {
                AndroidView({ context ->
                    VideoView(context).apply {
                        setOnPreparedListener {
                            length = it.duration.coerceAtLeast(0)
                            if (position > 0) seekTo(position)
                        }
                        setOnCompletionListener {
                            if (model.playbackEnded()) {
                                seekTo(0)
                                start()
                            }
                        }
                        setOnErrorListener { _, _, _ ->
                            failed = true
                            model.setPlaying(false)
                            true
                        }
                        setVideoPath(file.path)
                        view = this
                    }
                }, onRelease = {
                    it.stopPlayback()
                    if (view === it) view = null
                })
            }
            if (!shown) Trouble(state, playback, failed)
        }
        val seek = stringResource(R.string.seek_media)
        Slider(
            if (shown) position.toFloat() else 0f,
            {
                position = it.toInt()
                view?.seekTo(position)
            },
            Modifier.padding(horizontal = 16.dp).semantics { contentDescription = seek },
            enabled = shown,
            valueRange = 0f..length.coerceAtLeast(1).toFloat(),
        )
        Controls(model, playback, shown)
    }
}

/** What stands where the picture would: the file is on its way, or there is none to show. */
@Composable
private fun Trouble(state: AppState, playback: Playback, failed: Boolean) {
    val name = state.file?.name.orEmpty()
    Column(
        Modifier.fillMaxSize().background(MaterialTheme.colorScheme.surface).padding(16.dp)
            .semantics { liveRegion = LiveRegionMode.Polite },
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.Center,
    ) {
        if (playback.pending && !state.opening) {
            CircularProgressIndicator(Modifier.size(24.dp), strokeWidth = 2.dp)
            Text(stringResource(R.string.loading_media, name))
        } else {
            Text(if (failed && !playback.pending) stringResource(R.string.cannot_show) else stringResource(R.string.cannot_open_media, name))
        }
    }
}

/** Six buttons of 48 dp: they fit the narrowest phone whatever the text size. */
@Composable
private fun Controls(model: AppModel, playback: Playback, shown: Boolean) {
    val queue = playback.queue
    var choosing by rememberSaveable { mutableStateOf(false) }
    Row(
        Modifier.fillMaxWidth().padding(horizontal = 4.dp),
        horizontalArrangement = Arrangement.SpaceEvenly,
        verticalAlignment = Alignment.CenterVertically,
    ) {
        val on = stringResource(R.string.switch_on)
        val off = stringResource(R.string.switch_off)
        Control(Icons.shuffle, stringResource(R.string.shuffle_media), model::toggleShuffle, lit = queue.shuffled, says = if (queue.shuffled) on else off)
        Control(Icons.previous, stringResource(R.string.previous_media), model::playPrevious, enabled = queue.hasPrevious)
        Control(
            if (playback.playing) Icons.pause else Icons.play,
            stringResource(if (playback.playing) R.string.pause_media else R.string.play_media),
            { model.setPlaying(!playback.playing) },
            enabled = shown,
        )
        Control(Icons.next, stringResource(R.string.next_media), model::playNext, enabled = queue.hasNext)
        Control(
            if (queue.repeat == Repeat.One) Icons.repeatOne else Icons.repeat,
            stringResource(
                when (queue.repeat) {
                    Repeat.Off -> R.string.repeat_off
                    Repeat.All -> R.string.repeat_all
                    Repeat.One -> R.string.repeat_one
                },
            ),
            model::cycleRepeat,
            lit = queue.repeat != Repeat.Off,
        )
        Box {
            Control(
                Icons.timer,
                stringResource(R.string.sleep_timer, stringResource(queue.sleep.label)),
                { choosing = true },
                lit = queue.sleep != Sleep.Off,
            )
            DropdownMenu(choosing, { choosing = false }) {
                for (choice in Sleep.entries) {
                    DropdownMenuItem(
                        { Text(stringResource(choice.label)) },
                        {
                            choosing = false
                            model.setSleep(choice)
                        },
                        Modifier.semantics { selected = choice == queue.sleep },
                        trailingIcon = if (choice == queue.sleep) ({ Icon(Icons.check, null) }) else null,
                    )
                }
            }
        }
    }
}

private val Sleep.label
    get() = when (this) {
        Sleep.Off -> R.string.sleep_off
        Sleep.In15 -> R.string.sleep_15
        Sleep.In30 -> R.string.sleep_30
        Sleep.In45 -> R.string.sleep_45
        Sleep.In60 -> R.string.sleep_60
        Sleep.FileEnd -> R.string.sleep_end
    }

/** [lit] fills the button's circle, so that a mode that is on does not rest on colour alone. */
@Composable
private fun Control(
    icon: ImageVector,
    label: String,
    onClick: () -> Unit,
    enabled: Boolean = true,
    lit: Boolean = false,
    says: String? = null,
) {
    IconButton(
        onClick,
        Modifier.size(48.dp).semantics { if (says != null) stateDescription = says },
        enabled = enabled,
        colors = if (lit) {
            IconButtonDefaults.iconButtonColors(containerColor = MaterialTheme.colorScheme.surfaceVariant)
        } else {
            IconButtonDefaults.iconButtonColors()
        },
    ) { Icon(icon, label) }
}
