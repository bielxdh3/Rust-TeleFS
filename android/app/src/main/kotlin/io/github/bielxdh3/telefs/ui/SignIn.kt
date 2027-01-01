package io.github.bielxdh3.telefs.ui

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.relocation.bringIntoViewRequester
import androidx.compose.foundation.relocation.BringIntoViewRequester
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.error
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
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
import uniffi.telefs_android_bridge.CodeDelivery

private val COUNTRIES = listOf(
    R.string.country_br to "+55",
    R.string.country_pt to "+351",
    R.string.country_us to "+1",
    R.string.country_uk to "+44",
)

/** Scrolls the step's main action into sight when the keyboard opens: alone, only the field is. */
@Composable
private fun AboveKeyboard(action: @Composable () -> Unit) {
    val requester = remember { BringIntoViewRequester() }
    val keyboard = WindowInsets.ime.getBottom(LocalDensity.current)
    LaunchedEffect(keyboard) {
        if (keyboard == 0) return@LaunchedEffect
        // After the layout that made room for the keyboard.
        withFrameNanos {}
        requester.bringIntoView()
    }
    Box(Modifier.bringIntoViewRequester(requester)) { action() }
}

@Composable
fun SignInScreen(model: AppModel, state: AppState) {
    BoxWithConstraints(Modifier.fillMaxSize()) {
        val roomy = maxHeight >= 500.dp
        // At least as tall as the screen, so a weighted spacer can push the action down.
        Column(
            Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).heightIn(min = maxHeight).padding(24.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            if (state.waiting) Waiting()
            when (state.screen) {
                Screen.Qr -> {
                    Logo()
                    Qr(model, state)
                }
                Screen.Phone -> {
                    if (roomy) Logo()
                    Phone(model, state)
                }
                Screen.Code -> Code(model, state)
                Screen.DrivePassword -> DrivePassword(model, state)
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
private fun ColumnScope.Qr(model: AppModel, state: AppState) {
    if (state.qrExpired) {
        Heading(R.string.use_qr, R.string.qr_expired_text)
        Box(
            Modifier.align(Alignment.CenterHorizontally).size(200.dp)
                .background(MaterialTheme.colorScheme.surfaceVariant, RoundedCornerShape(8.dp)),
            contentAlignment = Alignment.Center,
        ) {
            Text(
                stringResource(R.string.qr_expired),
                Modifier.semantics { liveRegion = LiveRegionMode.Polite },
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        Spacer(Modifier.weight(1f))
        MainButton(stringResource(R.string.qr_new), model::newQr)
        OutlineButton(stringResource(R.string.use_phone), model::usePhone)
        return
    }
    Heading(R.string.use_qr, R.string.qr_text)
    val label = stringResource(R.string.qr_sample)
    // A sample pattern, not a scannable code; always dark on white, as a real one has to be.
    Canvas(Modifier.align(Alignment.CenterHorizontally).size(200.dp).background(Color.White).padding(12.dp).semantics { contentDescription = label }) {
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
    Spacer(Modifier.weight(1f))
    MainButton(stringResource(R.string.qr_demo), model::qrScanned)
    OutlineButton(stringResource(R.string.use_phone), model::usePhone)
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
    val name = stringResource(label)
    val problem = error?.let { stringResource(message(it)) }
    Column {
        var focused by remember { mutableStateOf(false) }
        val style = MaterialTheme.typography.titleLarge.copy(color = MaterialTheme.colorScheme.onSurface, fontWeight = FontWeight.Normal)
        BasicTextField(
            value,
            onValue,
            // No contentDescription: it would replace what was typed in what TalkBack reads.
            modifier.fillMaxWidth().onFocusChanged { focused = it.isFocused }.semantics { problem?.let { error(it) } },
            textStyle = style,
            cursorBrush = SolidColor(MaterialTheme.colorScheme.onSurface),
            singleLine = true,
            keyboardOptions = KeyboardOptions(keyboardType = keyboard, imeAction = ImeAction.Done),
            keyboardActions = KeyboardActions(onDone = { onDone() }),
            visualTransformation = transformation,
            decorationBox = { input ->
                // Label and prefix sit inside the field, so they are read with its value.
                Column {
                    Text(name, style = MaterialTheme.typography.labelMedium)
                    Row(Modifier.heightIn(min = 54.dp), verticalAlignment = Alignment.CenterVertically) {
                        if (prefix != null) {
                            Text("$prefix ", color = MaterialTheme.colorScheme.onSurfaceVariant, style = style.copy(color = Color.Unspecified))
                        }
                        Box(Modifier.weight(1f)) { input() }
                    }
                    val line = when {
                        error != null -> MaterialTheme.colorScheme.error
                        focused -> MaterialTheme.colorScheme.onSurface
                        else -> MaterialTheme.colorScheme.outline
                    }
                    Box(Modifier.fillMaxWidth().height(if (focused) 2.dp else 1.dp).background(line))
                }
            },
        )
        if (error != null) FieldError(error)
    }
}

private fun message(error: SignInError) = when (error) {
    SignInError.PhoneEmpty -> R.string.error_phone_empty
    SignInError.PhoneInvalid -> R.string.error_phone_invalid
    SignInError.CodeWrong -> R.string.error_code
    SignInError.PasswordEmpty -> R.string.error_password_empty
    SignInError.DrivePasswordWrong -> R.string.error_drive_password
    SignInError.PasswordWrong -> R.string.error_password_wrong
    SignInError.CodeExpired -> R.string.error_code_expired
    SignInError.TooMany -> R.string.error_too_many
    SignInError.Failed -> R.string.error_sign_in
}

@Composable
private fun FieldError(error: SignInError) {
    Text(
        stringResource(message(error)),
        Modifier.padding(top = 4.dp).semantics { liveRegion = LiveRegionMode.Polite },
        color = MaterialTheme.colorScheme.error,
        style = MaterialTheme.typography.bodySmall,
    )
}

// Telegram sends five digits; its e-mail codes have six, and it may lengthen either.
private const val MAX_CODE = 8

/** One field of digits, drawn as boxes: five until more are typed. */
@Composable
private fun CodeBoxes(value: String, onValue: (String) -> Unit, error: SignInError?, onDone: () -> Unit) {
    val name = stringResource(R.string.code_label)
    val problem = error?.let { stringResource(message(it)) }
    var focused by remember { mutableStateOf(false) }
    Column {
        BasicTextField(
            value,
            onValue,
            Modifier.fillMaxWidth().onFocusChanged { focused = it.isFocused }.semantics { problem?.let { error(it) } },
            singleLine = true,
            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number, imeAction = ImeAction.Done),
            keyboardActions = KeyboardActions(onDone = { onDone() }),
            decorationBox = {
                Column {
                    Text(name, style = MaterialTheme.typography.labelMedium)
                    Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                        repeat(maxOf(5, value.length)) { i ->
                            Column(Modifier.weight(1f, false).width(40.dp), horizontalAlignment = Alignment.CenterHorizontally) {
                                Box(Modifier.heightIn(min = 54.dp), contentAlignment = Alignment.Center) {
                                    Text(
                                        value.getOrNull(i)?.toString().orEmpty(),
                                        Modifier.clearAndSetSemantics {},
                                        style = MaterialTheme.typography.headlineMedium,
                                        fontFamily = FontFamily.Monospace,
                                    )
                                }
                                val active = activeBox(i, value.length, focused)
                                val line = when {
                                    error != null -> MaterialTheme.colorScheme.error
                                    active -> MaterialTheme.colorScheme.onSurface
                                    else -> MaterialTheme.colorScheme.outline
                                }
                                // Thicker too, so it does not rest on colour alone.
                                Box(Modifier.fillMaxWidth().height(if (active) 4.dp else 2.dp).background(line))
                            }
                        }
                    }
                }
            },
        )
        if (error != null) FieldError(error)
    }
}

@Composable
private fun OfflineSignIn(offline: Boolean) {
    if (!offline) return
    Text(
        stringResource(R.string.offline_sign_in),
        Modifier.semantics { liveRegion = LiveRegionMode.Polite },
        color = MaterialTheme.colorScheme.onSurfaceVariant,
    )
}

@Composable
private fun ColumnScope.Phone(model: AppModel, state: AppState) {
    var number by rememberSaveable { mutableStateOf("") }
    var country by rememberSaveable { mutableStateOf(0) }
    var open by remember { mutableStateOf(false) }
    val send = { model.sendCode(number, COUNTRIES[country].second) }
    Title(stringResource(R.string.phone_title))
    if (state.demo) Fine(stringResource(R.string.demo_phone))
    LinkButton(stringResource(R.string.country, stringResource(COUNTRIES[country].first), COUNTRIES[country].second), {
        open = true
    })
    DropdownMenu(open, { open = false }) {
        COUNTRIES.forEachIndexed { index, (name, code) ->
            DropdownMenuItem(
                text = { Text("${stringResource(name)} $code") },
                onClick = {
                    country = index
                    open = false
                },
                trailingIcon = if (index == country) ({ Icon(Icons.check, null) }) else null,
                modifier = Modifier.heightIn(min = 48.dp).semantics { selected = index == country },
            )
        }
    }
    val type = { value: String ->
        number = value
        model.editing()
    }
    // A number with its own country code does not take the chosen one too.
    val own = number.trimStart().let { it.startsWith("+") || it.startsWith("00") }
    val prefix = COUNTRIES[country].second.takeUnless { own }
    Field(number, type, R.string.phone_label, state.error, KeyboardType.Phone, send, prefix = prefix)
    Fine(stringResource(R.string.other_country))
    // shortcut: QR sign-in draws no real code yet, so only the demonstration offers it.
    if (state.demo) LinkButton(stringResource(R.string.use_qr), model::useQr)
    Spacer(Modifier.weight(1f))
    OfflineSignIn(state.offline)
    AboveKeyboard { MainButton(stringResource(R.string.send_code), send, enabled = !state.offline) }
}

@Composable
private fun ColumnScope.Code(model: AppModel, state: AppState) {
    // Not saveable: a sign-in code stays out of the saved instance state.
    var code by remember { mutableStateOf("") }
    val send = { model.submitCode(code) }
    Title(stringResource(R.string.code_title))
    val sent = when (state.codeDelivery) {
        CodeDelivery.PHONE -> R.string.code_text
        CodeDelivery.SMS -> R.string.code_sms
        CodeDelivery.CALL -> R.string.code_call
        CodeDelivery.EMAIL, CodeDelivery.EMAIL_SETUP_SENT -> R.string.code_email
        CodeDelivery.EMAIL_SETUP -> R.string.code_email_setup
    }
    Text(stringResource(sent), color = MaterialTheme.colorScheme.onSurfaceVariant)
    if (state.demo) Fine(stringResource(R.string.demo_code, FakeRepository.CODE))
    val type = { value: String ->
        code = value.filter(Char::isDigit).take(MAX_CODE)
        model.editing()
    }
    CodeBoxes(code, type, state.error, send)
    LinkButton(stringResource(R.string.resend_code), model::resendCode, state.resendWait == 0 && !state.offline)
    if (state.codeResent) {
        Text(
            stringResource(R.string.code_resent),
            Modifier.semantics { liveRegion = LiveRegionMode.Polite },
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            style = MaterialTheme.typography.bodySmall,
        )
    }
    LinkButton(stringResource(R.string.change_number), model::usePhone)
    Spacer(Modifier.weight(1f))
    OfflineSignIn(state.offline)
    AboveKeyboard { MainButton(stringResource(R.string.sign_in), send, enabled = !state.offline) }
}

@Composable
private fun ColumnScope.Password(model: AppModel, state: AppState) {
    // Not saveable: a password stays out of the saved instance state.
    var password by remember { mutableStateOf("") }
    val send = { model.submitPassword(password) }
    Title(stringResource(R.string.password_title))
    if (state.demo) Fine(stringResource(R.string.demo_password))
    Field(
        password,
        {
            password = it
            model.editing()
        }, R.string.password_label, state.error, KeyboardType.Password, send,
        transformation = PasswordVisualTransformation(),
    )
    state.passwordHint?.let {
        Text(stringResource(R.string.password_hint, it), color = MaterialTheme.colorScheme.onSurfaceVariant)
    }
    Spacer(Modifier.weight(1f))
    OfflineSignIn(state.offline)
    AboveKeyboard { MainButton(stringResource(R.string.sign_in), send, enabled = !state.offline) }
}

@Composable
private fun ColumnScope.DrivePassword(model: AppModel, state: AppState) {
    // Not saveable, like the account password.
    var password by remember { mutableStateOf("") }
    val unlock = { model.unlockDrive(password) }
    IconButton({ model.back() }, Modifier.offset(x = (-12).dp)) { Icon(Icons.back, stringResource(R.string.back)) }
    Title(stringResource(R.string.unlock_title, state.drive?.name.orEmpty()))
    if (state.demo) Fine(stringResource(R.string.demo_drive_password, FakeRepository.DRIVE_PASSWORD))
    Field(
        password,
        {
            password = it
            model.editing()
        }, R.string.drive_password_label, state.error, KeyboardType.Password, unlock,
        transformation = PasswordVisualTransformation(),
    )
    val hint by produceState<String?>(null, state.drive?.id) { value = state.drive?.let { model.drivePasswordHint(it.id) } }
    hint?.let {
        Text(stringResource(R.string.password_hint, it), color = MaterialTheme.colorScheme.onSurfaceVariant)
    }
    AboveKeyboard { MainButton(stringResource(R.string.unlock), unlock) }
}

@Composable
fun ConnectionError(model: AppModel) = Problem(Icons.close, stringResource(R.string.no_connection), logo = true) {
    MainButton(stringResource(R.string.retry), model::retryConnection)
}
