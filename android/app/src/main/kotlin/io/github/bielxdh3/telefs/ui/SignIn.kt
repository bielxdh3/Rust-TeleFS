package io.github.bielxdh3.telefs.ui

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.unit.dp
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.AppState
import io.github.bielxdh3.telefs.FakeRepository
import io.github.bielxdh3.telefs.R
import io.github.bielxdh3.telefs.Screen
import io.github.bielxdh3.telefs.SignInError

private val COUNTRIES = listOf(
    R.string.country_br to "+55",
    R.string.country_pt to "+351",
    R.string.country_us to "+1",
    R.string.country_uk to "+44",
)

@Composable
fun SignInScreen(model: AppModel, state: AppState) {
    BoxWithConstraints(Modifier.fillMaxSize()) {
        // At least as tall as the screen, so a weighted spacer can push the action down.
        Column(
            Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).heightIn(min = maxHeight).padding(24.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            val roomy = maxHeight >= 500.dp
            when (state.screen) {
                Screen.Qr -> {
                    Logo()
                    Qr(model)
                }
                Screen.Phone -> {
                    if (roomy) Logo()
                    Phone(model, state)
                }
                Screen.Code -> Code(model, state)
                else -> Password(model, state)
            }
        }
    }
}

@Composable
private fun Heading(title: Int, text: Int) {
    Title(stringResource(title))
    Text(stringResource(text), color = MaterialTheme.colorScheme.onSurfaceVariant)
}

@Composable
private fun Fine(text: String) =
    Text(text, color = MaterialTheme.colorScheme.onSurfaceVariant, style = MaterialTheme.typography.bodySmall)

@Composable
private fun ColumnScope.Qr(model: AppModel) {
    Heading(R.string.qr_title, R.string.qr_text)
    val label = stringResource(R.string.qr_sample)
    // A sample pattern, not a scannable code; always dark on white, as a real one has to be.
    Canvas(Modifier.size(200.dp).background(Color.White).padding(12.dp).semantics { contentDescription = label }) {
        val cell = size.width / 21
        for (x in 0 until 21) for (y in 0 until 21) {
            val corner = (x < 7 && (y < 7 || y > 13)) || (x > 13 && y < 7)
            val cx = if (x > 13) x - 14 else x
            val cy = if (y > 13) y - 14 else y
            val dark = if (corner) {
                cx == 0 || cx == 6 || cy == 0 || cy == 6 || (cx in 2..4 && cy in 2..4)
            } else {
                (x * 7 + y * 11 + x * y) % 5 < 2
            }
            if (dark) drawRect(Color.Black, Offset(x * cell, y * cell), Size(cell, cell))
        }
    }
    LinkButton(stringResource(R.string.use_phone), model::usePhone)
    Spacer(Modifier.weight(1f))
    MainButton(stringResource(R.string.qr_demo), model::qrScanned)
    Fine(stringResource(R.string.session_stays))
}

@Composable
private fun Field(
    value: String,
    onValue: (String) -> Unit,
    label: Int,
    error: SignInError?,
    keyboard: KeyboardType,
    onDone: () -> Unit,
    modifier: Modifier = Modifier,
    transformation: VisualTransformation = VisualTransformation.None,
    prefix: String? = null,
) {
    OutlinedTextField(
        value,
        onValue,
        modifier.fillMaxWidth(),
        label = { Text(stringResource(label)) },
        prefix = prefix?.let { { Text("$it ") } },
        isError = error != null,
        singleLine = true,
        keyboardOptions = KeyboardOptions(keyboardType = keyboard, imeAction = ImeAction.Done),
        keyboardActions = KeyboardActions(onDone = { onDone() }),
        visualTransformation = transformation,
        supportingText = error?.let {
            {
                val message = when (it) {
                    SignInError.PhoneEmpty -> R.string.error_phone_empty
                    SignInError.PhoneInvalid -> R.string.error_phone_invalid
                    SignInError.CodeWrong -> R.string.error_code
                    SignInError.PasswordEmpty -> R.string.error_password_empty
                }
                Text(stringResource(message), Modifier.semantics { liveRegion = LiveRegionMode.Polite })
            }
        },
    )
}

@Composable
private fun ColumnScope.Phone(model: AppModel, state: AppState) {
    var number by rememberSaveable { mutableStateOf("") }
    var country by rememberSaveable { mutableStateOf(0) }
    var open by remember { mutableStateOf(false) }
    val send = { model.sendCode(number) }
    Heading(R.string.phone_title, R.string.phone_text)
    LinkButton(stringResource(R.string.country, stringResource(COUNTRIES[country].first), COUNTRIES[country].second)) {
        open = true
    }
    DropdownMenu(open, { open = false }) {
        COUNTRIES.forEachIndexed { index, (name, code) ->
            DropdownMenuItem(
                text = { Text("${stringResource(name)} $code") },
                onClick = {
                    country = index
                    open = false
                },
                modifier = Modifier.heightIn(min = 48.dp),
            )
        }
    }
    val type = { value: String ->
        number = value
        model.editing()
    }
    Field(number, type, R.string.phone_label, state.error, KeyboardType.Phone, send, prefix = COUNTRIES[country].second)
    LinkButton(stringResource(R.string.use_qr), model::useQr)
    Spacer(Modifier.weight(1f))
    MainButton(stringResource(R.string.send_code), send)
}

@Composable
private fun ColumnScope.Code(model: AppModel, state: AppState) {
    var code by rememberSaveable { mutableStateOf("") }
    val send = { model.submitCode(code) }
    Heading(R.string.code_title, R.string.code_text)
    val type = { value: String ->
        code = value.filter(Char::isDigit).take(5)
        model.editing()
    }
    Field(code, type, R.string.code_label, state.error, KeyboardType.Number, send)
    LinkButton(stringResource(R.string.change_number), model::usePhone)
    Spacer(Modifier.weight(1f))
    MainButton(stringResource(R.string.sign_in), send)
    Fine(stringResource(R.string.demo_code, FakeRepository.CODE))
}

@Composable
private fun ColumnScope.Password(model: AppModel, state: AppState) {
    // Not saveable: a password stays out of the saved instance state.
    var password by remember { mutableStateOf("") }
    val send = { model.submitPassword(password) }
    Heading(R.string.password_title, R.string.password_text)
    Field(
        password,
        {
            password = it
            model.editing()
        }, R.string.password_label, state.error, KeyboardType.Password, send,
        transformation = PasswordVisualTransformation(),
    )
    Spacer(Modifier.weight(1f))
    MainButton(stringResource(R.string.sign_in), send)
    Fine(stringResource(R.string.demo_password))
}
