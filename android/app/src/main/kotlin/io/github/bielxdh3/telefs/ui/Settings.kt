package io.github.bielxdh3.telefs.ui

import android.content.Context
import androidx.activity.compose.LocalActivity
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.wrapContentHeight
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.AppState
import io.github.bielxdh3.telefs.MainActivity
import io.github.bielxdh3.telefs.R

@Composable
fun SettingsScreen(model: AppModel, state: AppState, theme: String, onTheme: (String) -> Unit) {
    val activity = LocalActivity.current!!
    val prefs = remember { activity.getSharedPreferences(MainActivity.PREFS, Context.MODE_PRIVATE) }
    val language = prefs.getString(MainActivity.LANGUAGE, "").orEmpty()

    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState())) {
        Title(stringResource(R.string.tab_settings), Modifier.padding(16.dp))
        Section(stringResource(R.string.theme))
        Choices(
            listOf("" to R.string.follow_phone, "light" to R.string.theme_light, "dark" to R.string.theme_dark),
            theme,
            onTheme,
        )
        Section(stringResource(R.string.language))
        // Each language is named in itself.
        Choices(
            listOf("" to R.string.follow_phone, "pt-BR" to R.string.language_pt, "en" to R.string.language_en),
            language,
        ) {
            if (it != language) {
                prefs.edit().putString(MainActivity.LANGUAGE, it).commit()
                activity.recreate()
            }
        }
        Section(stringResource(R.string.demo))
        Row(
            Modifier.fillMaxWidth()
                .toggleable(state.offline, role = Role.Switch, onValueChange = model::setOffline)
                .heightIn(min = 56.dp).padding(horizontal = 16.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(stringResource(R.string.demo_offline), Modifier.weight(1f))
            Switch(state.offline, null)
        }
        Row(
            Modifier.fillMaxWidth()
                .toggleable(state.catalogError, role = Role.Switch, onValueChange = model::setCatalogError)
                .heightIn(min = 56.dp).padding(horizontal = 16.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(stringResource(R.string.demo_catalog_error), Modifier.weight(1f))
            Switch(state.catalogError, null)
        }
        Text(
            stringResource(R.string.demo_lose_access),
            Modifier.fillMaxWidth().clickable(role = Role.Button, onClick = model::loseAccess)
                .heightIn(min = 56.dp).wrapContentHeight().padding(horizontal = 16.dp),
        )
        HorizontalDivider(Modifier.padding(top = 8.dp))
        // A full-width row, so it starts where the other rows do.
        Text(
            stringResource(R.string.sign_out),
            Modifier.fillMaxWidth().clickable(role = Role.Button, onClick = model::signOut)
                .heightIn(min = 56.dp).wrapContentHeight().padding(horizontal = 16.dp),
            color = MaterialTheme.colorScheme.primary,
            style = MaterialTheme.typography.labelLarge,
        )
    }
}

@Composable
private fun Choices(options: List<Pair<String, Int>>, selected: String, onSelect: (String) -> Unit) {
    Column(Modifier.selectableGroup()) {
        for ((value, label) in options) {
            Row(
                Modifier.fillMaxWidth()
                    .selectable(value == selected, role = Role.RadioButton) { onSelect(value) }
                    .heightIn(min = 48.dp).padding(horizontal = 16.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                RadioButton(value == selected, null)
                Text(stringResource(label))
            }
        }
    }
}
