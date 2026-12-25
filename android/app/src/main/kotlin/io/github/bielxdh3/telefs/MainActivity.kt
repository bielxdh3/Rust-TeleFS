package io.github.bielxdh3.telefs

import android.content.Context
import android.content.res.Configuration
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.viewModels
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.ViewModel
import io.github.bielxdh3.telefs.ui.App
import java.util.Locale

class AppViewModel : ViewModel() {
    val model = AppModel()
    var state by mutableStateOf(model.state)
        private set

    init {
        model.onChange = { state = it }
    }
}

class MainActivity : ComponentActivity() {
    private val viewModel: AppViewModel by viewModels()

    // The language picked in Settings; empty follows the phone.
    override fun attachBaseContext(base: Context) {
        val tag = base.getSharedPreferences(PREFS, MODE_PRIVATE).getString(LANGUAGE, "").orEmpty()
        if (tag.isEmpty()) return super.attachBaseContext(base)
        val configuration = Configuration(base.resources.configuration)
        configuration.setLocale(Locale.forLanguageTag(tag))
        super.attachBaseContext(base.createConfigurationContext(configuration))
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setContent { App(viewModel.model, viewModel.state) }
    }

    companion object {
        const val PREFS = "ui"
        const val LANGUAGE = "language"
        const val THEME = "theme"
    }
}
