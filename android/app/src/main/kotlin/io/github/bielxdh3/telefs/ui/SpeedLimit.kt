package io.github.bielxdh3.telefs.ui

import android.content.SharedPreferences
import androidx.activity.compose.LocalActivity
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import io.github.bielxdh3.telefs.DEFAULT_RATE
import io.github.bielxdh3.telefs.LIMIT_DOWNLOAD
import io.github.bielxdh3.telefs.LIMIT_UPLOAD
import io.github.bielxdh3.telefs.R
import io.github.bielxdh3.telefs.megabytes
import io.github.bielxdh3.telefs.rateKey

/** A switch and a number for each direction. */
@Composable
fun SpeedLimits(prefs: SharedPreferences, changed: () -> Unit) {
    Section(stringResource(R.string.speed_limit))
    Direction(prefs, LIMIT_UPLOAD, R.string.speed_limit_upload, R.string.speed_upload, changed)
    Direction(prefs, LIMIT_DOWNLOAD, R.string.speed_limit_download, R.string.speed_download, changed)
}

@Composable
private fun Direction(prefs: SharedPreferences, key: String, switch: Int, unit: Int, changed: () -> Unit) {
    var on by remember { mutableStateOf(prefs.getBoolean(key, false)) }
    var typed by rememberSaveable { mutableStateOf(prefs.getString(rateKey(key), DEFAULT_RATE).orEmpty()) }
    var focused by remember { mutableStateOf(false) }
    val focus = LocalFocusManager.current
    val activity = LocalActivity.current
    fun commit() {
        // Turning the phone is not the end of typing.
        if (activity?.isChangingConfigurations == true) return
        val kept = prefs.getString(rateKey(key), DEFAULT_RATE).orEmpty()
        // A number that is not taken must not stay on screen as if it were in force.
        if (megabytes(typed) == null) typed = kept
        if (typed == kept) return
        prefs.edit().putString(rateKey(key), typed).apply()
        changed()
    }
    // Leaving the screen ends the editing too.
    DisposableEffect(Unit) { onDispose { commit() } }
    Row(
        Modifier.fillMaxWidth()
            .toggleable(on, role = Role.Switch) {
                on = it
                prefs.edit().putBoolean(key, it).apply()
                changed()
            }
            .heightIn(min = 56.dp).padding(horizontal = 16.dp, vertical = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Text(stringResource(switch), Modifier.weight(1f))
        Switch(on, null)
    }
    // The unit is in the label, so it shows even with nothing typed.
    OutlinedTextField(
        typed,
        { new -> typed = new.filter { it in '0'..'9' || it == '.' || it == ',' }.take(6) },
        Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 4.dp)
            .onFocusChanged {
                if (focused && !it.isFocused) commit()
                focused = it.isFocused
            },
        enabled = on,
        label = { Text(stringResource(unit)) },
        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Decimal, imeAction = ImeAction.Done),
        keyboardActions = KeyboardActions(onDone = {
            commit()
            focus.clearFocus()
        }),
        singleLine = true,
    )
}
